import type {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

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

// The permission middleware, tagged with what it was asked to check.
const permissionChecks: Array<unknown> = [];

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
    requirePermission: jest.fn().mockImplementation((check: unknown) => {
      const middleware: jest.Mock = jest.fn();
      permissionChecks.push({ middleware, check });
      return middleware;
    }),
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

import PrometheusAPI, {
  PROMETHEUS_API_PATH,
  PROMETHEUS_BUILD_INFO,
  readApiKeyFromAuthorization,
} from "../../../Server/API/PrometheusAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import CompatibleQueryRateLimit, {
  COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
  CompatibleQueryRateLimitOutcome,
} from "../../../Server/Middleware/CompatibleQueryRateLimit";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../Server/Infrastructure/Redis";
import SingleFlight from "../../../Server/Utils/SingleFlight";
import FakeCounterRedis from "../TestingUtils/Redis/FakeCounterRedis";
import Response from "../../../Server/Utils/Response";
import MetricService from "../../../Server/Services/MetricService";
import MetricTypeService from "../../../Server/Services/MetricTypeService";
import TelemetryReadAccess from "../../../Server/Utils/Telemetry/TelemetryReadAccess";
import { getMetricReadPermissions } from "../../../Server/Utils/Telemetry/MetricReadPermissions";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";

/*
 * The Prometheus HTTP API's routes (issue #6796): who may call them, how a
 * Prometheus client's credentials reach the API key check, and a query
 * answered end to end with ClickHouse in a test double.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "5a6d3b1c-7f8e-4a2b-9c0d-1e2f3a4b5c6d",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "0f1e2d3c-4b5a-4968-8776-655443322110",
);
const API_KEY: string = "8c5e3a2b-1d4f-4e6a-9b7c-0d1e2f3a4b5c";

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
  method: string;
  path: string;
  query?: Record<string, unknown>;
  body?: Record<string, unknown>;
  params?: Record<string, string>;
}) => Promise<{ next: jest.Mock }> = async (data: {
  method: string;
  path: string;
  query?: Record<string, unknown>;
  body?: Record<string, unknown>;
  params?: Record<string, string>;
}): Promise<{ next: jest.Mock }> => {
  const route: RecordedRoute = findRoute(
    data.method,
    `${PROMETHEUS_API_PATH}${data.path}`,
  );
  const handler: RouteHandler = route.handlers[route.handlers.length - 1]!;
  const next: jest.Mock = jest.fn();

  await handler(
    {
      params: data.params || {},
      query: data.query || {},
      body: data.body || {},
      headers: {},
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  return { next };
};

const lastAnswer: () => { body: JSONObject; statusCode: number } = (): {
  body: JSONObject;
  statusCode: number;
} => {
  const calls: Array<Array<unknown>> = (
    Response.sendJsonObjectResponse as jest.Mock
  ).mock.calls as Array<Array<unknown>>;
  const last: Array<unknown> = calls[calls.length - 1]!;
  const options: { statusCode?: { toNumber: () => number } } | undefined =
    last[3] as { statusCode?: { toNumber: () => number } } | undefined;

  return {
    body: last[2] as JSONObject,
    statusCode: options?.statusCode?.toNumber() ?? 200,
  };
};

describe("Prometheus API routes", () => {
  const statements: Array<Statement> = [];

  beforeEach(() => {
    statements.length = 0;
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({ tenantId: PROJECT_ID } as never);
    jest
      .spyOn(TelemetryReadAccess, "getServiceFilter")
      .mockResolvedValue({ serviceIds: [SERVICE_ID] });
    jest
      .spyOn(MetricTypeService, "findBy")
      .mockResolvedValue([{ name: "http_requests" } as MetricType] as never);
    jest
      .spyOn(MetricService, "executeQuery")
      .mockImplementation(
        async (statement: Statement | string): Promise<never> => {
          /*
           * The service takes a bare string too; the routes bind every
           * read's values in a Statement, which the tests below read.
           */
          statements.push(statement as Statement);
          const rows: Array<JSONObject> = [];

          // A counter that grows by 60 a minute: one per second.
          for (let minute: number = 1; minute <= 10; minute++) {
            rows.push({
              name: "http_requests",
              metricPointType: "Sum",
              aggregationTemporality: "Cumulative",
              attributes: { "resource.service.name": "checkout" },
              timestampMs: String(minute * 60000),
              value: minute * 60,
            });
          }

          return {
            json: async (): Promise<{ data: Array<JSONObject> }> => {
              return { data: rows };
            },
          } as never;
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
    (Response.sendJsonObjectResponse as jest.Mock).mockClear();
  });

  test("is one router, served under /api", () => {
    expect(PrometheusAPI).toBeDefined();
    expect(PROMETHEUS_API_PATH).toBe("/prometheus/api/v1");
  });

  test.each([
    ["GET", "/query"],
    ["POST", "/query"],
    ["GET", "/query_range"],
    ["POST", "/query_range"],
    ["GET", "/series"],
    ["POST", "/series"],
    ["GET", "/labels"],
    ["POST", "/labels"],
    ["GET", "/label/:labelName/values"],
    ["GET", "/metadata"],
    ["GET", "/status/buildinfo"],
    ["GET", "/query_exemplars"],
    ["GET", "/rules"],
    ["GET", "/alerts"],
  ])(
    "%s %s needs a caller who may read metrics",
    (method: string, path: string) => {
      const route: RecordedRoute = findRoute(
        method,
        `${PROMETHEUS_API_PATH}${path}`,
      );

      expect(route.handlers).toContain(
        UserMiddleware.getUserMiddleware as unknown as RouteHandler,
      );
      expect(route.handlers).toContain(
        UserMiddleware.requireUserAuthentication as unknown as RouteHandler,
      );

      const permission: { middleware: jest.Mock; check: unknown } =
        permissionChecks[0] as { middleware: jest.Mock; check: unknown };

      expect(route.handlers).toContain(
        permission.middleware as unknown as RouteHandler,
      );
    },
  );

  test("checks the permissions the Metric model declares", () => {
    expect(permissionChecks).toHaveLength(1);
    expect((permissionChecks[0] as { check: unknown }).check).toEqual({
      permissions: getMetricReadPermissions(),
      wildcard: Permission.ReadAllOperationalResources,
    });
  });

  test("a project over its rate is answered 429 in Prometheus' envelope, before a series is read", async () => {
    jest.spyOn(CompatibleQueryRateLimit, "consume").mockResolvedValue({
      outcome: CompatibleQueryRateLimitOutcome.RateLimited,
      retryAfterSeconds: 7,
      isFirstRejectionInWindow: false,
    });

    const route: RecordedRoute = findRoute(
      "POST",
      `${PROMETHEUS_API_PATH}/query_range`,
    );
    // After the permission check, before the handler.
    const rateLimit: RouteHandler = route.handlers[route.handlers.length - 2]!;
    const setHeader: jest.Mock = jest.fn();
    const next: jest.Mock = jest.fn();

    await rateLimit(
      { tenantId: PROJECT_ID, headers: {} } as unknown as ExpressRequest,
      { setHeader } as unknown as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
    expect(setHeader).toHaveBeenCalledWith("Retry-After", "7");
    expect(lastAnswer()).toEqual({
      statusCode: 429,
      body: {
        status: "error",
        errorType: "unavailable",
        error: COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
      },
    });
    expect(statements).toHaveLength(0);
  });

  test("a range query reads the caller's project and services, and answers in Prometheus' shape", async () => {
    await call({
      method: "POST",
      path: "/query_range",
      body: {
        query: "sum by (job) (rate(http_requests_total[5m]))",
        start: "540",
        end: "600",
        step: "60",
      },
    });

    expect(lastAnswer()).toEqual({
      statusCode: 200,
      body: {
        status: "success",
        data: {
          resultType: "matrix",
          result: [
            {
              metric: { job: "checkout" },
              values: [
                [540, "1"],
                [600, "1"],
              ],
            },
          ],
        },
      },
    });

    expect(statements).toHaveLength(1);
    expect(Object.values(statements[0]!.query_params)).toContain(
      PROJECT_ID.toString(),
    );
    expect(Object.values(statements[0]!.query_params)).toContainEqual([
      SERVICE_ID.toString(),
    ]);
  });

  test("an instant query over GET", async () => {
    await call({
      method: "GET",
      path: "/query",
      query: { query: "sum(http_requests_total)", time: "600" },
    });

    expect(lastAnswer().body).toEqual({
      status: "success",
      data: {
        resultType: "vector",
        result: [{ metric: {}, value: [600, "600"] }],
      },
    });
  });

  test("a query mistake answers 400 with Prometheus' errorType", async () => {
    await call({
      method: "GET",
      path: "/query",
      query: { query: "rate(http_requests_total)" },
    });

    const answer: { body: JSONObject; statusCode: number } = lastAnswer();

    expect(answer.statusCode).toBe(400);
    expect(answer.body["status"]).toBe("error");
    expect(answer.body["errorType"]).toBe("bad_data");
    expect(answer.body["error"]).toContain("must be a range vector");
    expect(statements).toHaveLength(0);
  });

  test("series answers the label sets match[] selects", async () => {
    await call({
      method: "GET",
      path: "/series",
      query: { "match[]": "http_requests_total", start: "0", end: "600" },
    });

    expect(lastAnswer().body).toEqual({
      status: "success",
      data: [
        {
          __name__: "http_requests_total",
          job: "checkout",
          resource_service_name: "checkout",
        },
      ],
    });
  });

  test("series without match[] is refused", async () => {
    await call({ method: "GET", path: "/series" });

    expect(lastAnswer().statusCode).toBe(400);
    expect(lastAnswer().body["error"]).toContain("match[]");
  });

  test("label values with match[] are read from the series", async () => {
    await call({
      method: "GET",
      path: "/label/:labelName/values",
      params: { labelName: "job" },
      query: { "match[]": "http_requests_total", start: "0", end: "600" },
    });

    expect(lastAnswer().body).toEqual({
      status: "success",
      data: ["checkout"],
    });
  });

  test("buildinfo says it is a Prometheus 3 API", async () => {
    await call({ method: "GET", path: "/status/buildinfo" });

    expect(lastAnswer().body).toEqual({
      status: "success",
      data: PROMETHEUS_BUILD_INFO,
    });
  });

  test("rules and alerts are empty: OneUptime alerts with monitors", async () => {
    await call({ method: "GET", path: "/rules" });
    expect(lastAnswer().body).toEqual({
      status: "success",
      data: { groups: [] },
    });

    await call({ method: "GET", path: "/alerts" });
    expect(lastAnswer().body).toEqual({
      status: "success",
      data: { alerts: [] },
    });
  });

  test("a request with no project is handed to the server's error handling", async () => {
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({} as never);

    const { next } = await call({
      method: "GET",
      path: "/query",
      query: { query: "up" },
    });

    expect(next).toHaveBeenCalled();
    expect(String((next.mock.calls[0] as Array<unknown>)[0])).toContain(
      "names no project",
    );
  });

  /*
   * WHAT A PROJECT'S MINUTE COUNTS (#12690): every request is one of its
   * 12,000, and a query is one of its 1,200 only when it is worked out -
   * a lookup each time, query and query_range when their answer is not
   * kept. Through the routes' own rate-limit middleware and handlers, with
   * Valkey's counters and kept answers in memory.
   */
  describe("a project's rate counts the queries worked out, not the answers kept", () => {
    const MINUTE_MS: number = 60 * 1000;
    // A minute that starts on a slot: the rows above are its last ten minutes.
    const MINUTE_START_MS: number = 10 * MINUTE_MS;

    let counters: FakeCounterRedis;
    const kept: Map<string, string> = new Map<string, string>();

    beforeEach(() => {
      counters = new FakeCounterRedis();
      kept.clear();
      SingleFlight.clear();
      jest.spyOn(Redis, "getClient").mockReturnValue(counters as never);
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(
          async (namespace: string, key: string): Promise<string | null> => {
            return kept.get(`${namespace}|${key}`) ?? null;
          },
        );
      jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(
          async (
            namespace: string,
            key: string,
            value: string,
          ): Promise<void> => {
            kept.set(`${namespace}|${key}`, value);
          },
        );
      jest.spyOn(Date, "now").mockReturnValue(MINUTE_START_MS);
    });

    afterEach(() => {
      delete process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"];
    });

    // The answers CompatibleQueryAnswerCache kept: one for each worked out.
    const keptAnswers: () => number = (): number => {
      return Array.from(kept.keys()).filter((key: string): boolean => {
        return key.startsWith("compatible-query-prometheus-");
      }).length;
    };

    interface Answered {
      statusCode: number;
      body: JSONObject;
      retryAfter: string | undefined;
    }

    // One request through the route's rate limit, then its handler.
    const ask: (data: {
      method?: string;
      path: string;
      query: Record<string, unknown>;
    }) => Promise<Answered> = async (data: {
      method?: string;
      path: string;
      query: Record<string, unknown>;
    }): Promise<Answered> => {
      const route: RecordedRoute = findRoute(
        data.method || "GET",
        `${PROMETHEUS_API_PATH}${data.path}`,
      );
      const headers: Record<string, string> = {};
      const req: ExpressRequest = {
        tenantId: PROJECT_ID,
        params: {},
        query: data.query,
        body: {},
        headers: {},
      } as unknown as ExpressRequest;
      const res: ExpressResponse = {
        setHeader: (name: string, value: string): void => {
          headers[name] = value;
        },
      } as unknown as ExpressResponse;
      let isHandedOn: boolean = false;

      await route.handlers[route.handlers.length - 2]!(req, res, (() => {
        isHandedOn = true;
      }) as unknown as NextFunction);

      if (isHandedOn) {
        await route.handlers[route.handlers.length - 1]!(
          req,
          res,
          jest.fn() as unknown as NextFunction,
        );
      }

      return { ...lastAnswer(), retryAfter: headers["Retry-After"] };
    };

    // A Grafana panel's range query at nowMs, over the five minutes before it.
    const panel: (number: number, nowMs: number) => Promise<Answered> = (
      number: number,
      nowMs: number,
    ): Promise<Answered> => {
      jest.spyOn(Date, "now").mockReturnValue(nowMs);

      return ask({
        path: "/query_range",
        query: {
          query: `sum by (job) (rate(http_requests_total[5m])) * ${number}`,
          start: String(nowMs / 1000 - 300),
          end: String(nowMs / 1000),
          step: "15",
        },
      });
    };

    const tooMany: (retryAfter: string) => Answered = (
      retryAfter: string,
    ): Answered => {
      return {
        statusCode: 429,
        body: {
          status: "error",
          errorType: "unavailable",
          error: COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
        },
        retryAfter,
      };
    };

    test("an answer kept is a request, not a query: once the queries are spent, kept answers are still given, and new queries are refused before they read", async () => {
      process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"] = "3";

      // One panel, asked ten times in its slot: worked out once.
      for (let index: number = 0; index < 10; index++) {
        expect(
          (await panel(1, MINUTE_START_MS + index * 1000)).statusCode,
        ).toBe(200);
      }

      const readsOfOneQuery: number = statements.length;

      expect(readsOfOneQuery).toBeGreaterThan(0);

      // Two more queries: the project's three.
      expect((await panel(2, MINUTE_START_MS + 10_000)).statusCode).toBe(200);
      expect((await panel(3, MINUTE_START_MS + 10_000)).statusCode).toBe(200);
      expect(statements).toHaveLength(3 * readsOfOneQuery);

      // A fourth is refused, in Prometheus' envelope, and reads nothing.
      expect(await panel(4, MINUTE_START_MS + 15_000)).toEqual(tooMany("45"));
      expect(statements).toHaveLength(3 * readsOfOneQuery);

      // The answers kept for this slot are still given.
      expect((await panel(2, MINUTE_START_MS + 12_000)).statusCode).toBe(200);
      expect((await panel(1, MINUTE_START_MS + 14_000)).statusCode).toBe(200);

      // An instant query, and a lookup - a query each time - are refused.
      jest.spyOn(Date, "now").mockReturnValue(MINUTE_START_MS + 15_000);

      expect(
        await ask({
          path: "/query",
          query: { query: "sum(http_requests_total)" },
        }),
      ).toEqual(tooMany("45"));
      expect(
        await ask({
          path: "/series",
          query: { "match[]": "http_requests_total", start: "0", end: "600" },
        }),
      ).toEqual(tooMany("45"));
      expect(statements).toHaveLength(3 * readsOfOneQuery);
    });

    test("a project's requests are held too: past ten times its queries, a kept answer is refused", async () => {
      process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"] = "3";

      const statusCodes: Array<number> = [];

      for (let index: number = 0; index < 31; index++) {
        statusCodes.push(
          (await panel(1, MINUTE_START_MS + index * 400)).statusCode,
        );
      }

      expect(statusCodes.slice(0, 30)).toEqual(Array(30).fill(200));
      expect(statusCodes[30]).toBe(429);
    });

    test("the next minute starts again", async () => {
      process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"] = "1";

      expect((await panel(1, MINUTE_START_MS)).statusCode).toBe(200);
      expect((await panel(2, MINUTE_START_MS + 1000)).statusCode).toBe(429);

      expect((await panel(2, MINUTE_START_MS + MINUTE_MS)).statusCode).toBe(
        200,
      );
    });

    test("three viewers of a 40-panel dashboard refreshing every 5 seconds are never refused, at the limits OneUptime ships with", async () => {
      const statusCodes: Map<number, number> = new Map<number, number>();

      for (
        let refreshMs: number = 0;
        refreshMs < MINUTE_MS;
        refreshMs += 5000
      ) {
        for (let viewer: number = 0; viewer < 3; viewer++) {
          // Each viewer's refresh a little after the last one's.
          const nowMs: number = MINUTE_START_MS + refreshMs + viewer * 700;

          for (let number: number = 1; number <= 40; number++) {
            const statusCode: number = (await panel(number, nowMs)).statusCode;
            statusCodes.set(statusCode, (statusCodes.get(statusCode) || 0) + 1);
          }
        }
      }

      // 1,440 requests, every one answered.
      expect(Array.from(statusCodes.entries())).toEqual([[200, 1440]]);

      // 160 worked out - each panel once in each of the minute's four slots - and counted.
      const queries: number = Array.from(counters.counters.entries())
        .filter(([key]: [string, number]): boolean => {
          return !key.includes(":requests:");
        })
        .reduce((sum: number, [, count]: [string, number]): number => {
          return sum + count;
        }, 0);

      expect(queries).toBe(160);
      expect(keptAnswers()).toBe(160);
    }, 60_000);

    test("a client sending 1,300 different queries a minute is refused from its 1,201st, before it reads", async () => {
      const refusedAt: Array<number> = [];

      for (let number: number = 1; number <= 1300; number++) {
        const nowMs: number = MINUTE_START_MS + number * 40;
        const answer: Answered = await panel(number, nowMs);

        if (answer.statusCode !== 200) {
          expect(answer).toEqual(
            tooMany(String(60 - Math.floor((nowMs - MINUTE_START_MS) / 1000))),
          );
          refusedAt.push(number);
        }
      }

      expect(refusedAt).toHaveLength(100);
      expect(refusedAt[0]).toBe(1201);
      expect(keptAnswers()).toBe(1200);
    }, 60_000);
  });
});

describe("a Prometheus client's credentials", () => {
  test("a bearer API key is read", () => {
    expect(readApiKeyFromAuthorization(`Bearer ${API_KEY}`)).toBe(API_KEY);
    expect(readApiKeyFromAuthorization(`bearer  ${API_KEY}`)).toBe(API_KEY);
  });

  test("a basic-auth password, or a user name alone, is read", () => {
    const encode: (text: string) => string = (text: string): string => {
      return Buffer.from(text).toString("base64");
    };

    expect(
      readApiKeyFromAuthorization(`Basic ${encode(`grafana:${API_KEY}`)}`),
    ).toBe(API_KEY);
    expect(readApiKeyFromAuthorization(`Basic ${encode(`${API_KEY}:`)}`)).toBe(
      API_KEY,
    );
    expect(
      readApiKeyFromAuthorization(`Basic ${encode("user:password")}`),
    ).toBe(undefined);
  });

  test("a signed-in session's token is left alone", () => {
    expect(
      readApiKeyFromAuthorization("Bearer eyJhbGciOiJIUzI1NiJ9.e30.abc"),
    ).toBeUndefined();
    expect(readApiKeyFromAuthorization(undefined)).toBeUndefined();
    expect(readApiKeyFromAuthorization("Bearer")).toBeUndefined();
    expect(readApiKeyFromAuthorization(`Token ${API_KEY}`)).toBeUndefined();
  });

  test("the key is moved to the ApiKey header before the user is read", () => {
    const route: RecordedRoute = findRoute(
      "GET",
      `${PROMETHEUS_API_PATH}/query`,
    );
    const translate: RouteHandler = route.handlers[0]!;
    const req: ExpressRequest = {
      headers: { authorization: `Bearer ${API_KEY}` },
    } as unknown as ExpressRequest;
    const next: jest.Mock = jest.fn();

    translate(req, {} as ExpressResponse, next as unknown as NextFunction);

    expect(req.headers["apikey"]).toBe(API_KEY);
    expect(req.headers["authorization"]).toBeUndefined();
    expect(next).toHaveBeenCalled();
    expect(route.handlers.indexOf(translate)).toBeLessThan(
      route.handlers.indexOf(
        UserMiddleware.getUserMiddleware as unknown as RouteHandler,
      ),
    );
  });

  test("an ApiKey header already sent is kept", () => {
    const route: RecordedRoute = findRoute(
      "GET",
      `${PROMETHEUS_API_PATH}/query`,
    );
    const translate: RouteHandler = route.handlers[0]!;
    const req: ExpressRequest = {
      headers: { apikey: "existing", authorization: `Bearer ${API_KEY}` },
    } as unknown as ExpressRequest;

    translate(req, {} as ExpressResponse, jest.fn() as unknown as NextFunction);

    expect(req.headers["apikey"]).toBe("existing");
  });
});
