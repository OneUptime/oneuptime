import CommonAPI from "../../../Server/API/CommonAPI";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import LogAggregationService from "../../../Server/Services/LogAggregationService";
import TraceAggregationService from "../../../Server/Services/TraceAggregationService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import SingleFlight from "../../../Server/Utils/SingleFlight";
import TelemetryReadAccess from "../../../Server/Utils/Telemetry/TelemetryReadAccess";
import TelemetryReadScopeUtil, {
  TelemetryReadScope,
} from "../../../Server/Utils/Telemetry/TelemetryReadScope";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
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

/*
 * POST /telemetry/traces/analytics and POST /telemetry/logs/analytics keep
 * each answer for the window's snapped minute, as the histograms beside
 * them do (#12265). A dashboard's Trace Chart, Trace Table and log chart
 * widgets read them on every refresh tick for every viewer, and a
 * service's, a cloud app's or a RUM app's overview for everyone who opens
 * it: each read aggregates the whole window. With 8M spans a day, a 24 hour
 * p95 by service is two statements reading 16M rows (0.47 s), a count by
 * http.route 16M rows and 5.6 GB (1.05 s). Identical requests in one
 * snapped window are now answered once, through runWithTelemetryWindowCache:
 * Redis across pods, SingleFlight on one.
 *
 * The key is the request after read-access scoping, resource scopes and
 * hashed addresses, so these pin, for both routes and every chart type:
 * an identical request is answered from what was kept and the same as the
 * read answered it; any field of the request, the window's next snapped
 * slot, another project and a narrower read scope each read again; a
 * failed read is not kept; concurrent identical requests share one read
 * even without Redis.
 *
 * GlobalCache is an in-memory map here. The route harness is the one
 * LogAnalyticsAPI.test.ts uses: the guard chain runs for real, the reads
 * are spied on.
 */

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

type RecordRouteFunction = (
  method: string,
) => (uri: string, ...handlers: Array<RouterFunction>) => void;

const recordRoute: RecordRouteFunction = (method: string) => {
  return (uri: string, ...handlers: Array<RouterFunction>): void => {
    recordedRoutes.push({
      method: method.toUpperCase(),
      uri: uri,
      handlers: handlers,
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

type ChartType = "timeseries" | "toplist" | "table";

const CHART_TYPES: Array<ChartType> = ["timeseries", "toplist", "table"];

interface Principal {
  request: JSONObject;
  databaseProps: DatabaseCommonInteractionProps;
}

function buildViewer(projectId: ObjectID): Principal {
  const userId: ObjectID = ObjectID.generate();

  // isBlockPermission must be an explicit false; see LogErrorPatternAPI.test.ts.
  const userPermissions: Array<UserPermission> = [
    Permission.ProjectMember,
    Permission.TelemetryViewer,
  ].map((permission: Permission): UserPermission => {
    return {
      _type: "UserPermission",
      permission: permission,
      labelIds: [],
      isBlockPermission: false,
    };
  });

  const permissionMap: Dictionary<UserTenantAccessPermission> = {};
  permissionMap[projectId.toString()] = {
    _type: "UserTenantAccessPermission",
    projectId: projectId,
    permissions: userPermissions,
  };

  return {
    request: {
      userType: UserType.User,
      tenantId: projectId,
      userTenantAccessPermission: permissionMap,
      userAuthorization: { userId: userId },
    } as unknown as JSONObject,
    databaseProps: {
      tenantId: projectId,
      userId: userId,
      userType: UserType.User,
      userTenantAccessPermission: permissionMap,
    },
  };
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

interface CallResult {
  json: JSONObject | undefined;
  error: unknown;
}

/*
 * What a mocked Response method sent on `res`: each call's own response
 * object tells its answer apart from one sent at the same time.
 */
function sentOn(mock: unknown, res: ExpressResponse): unknown {
  const calls: Array<Array<unknown>> = (
    mock as { mock: { calls: Array<Array<unknown>> } }
  ).mock.calls;

  const call: Array<unknown> | undefined = calls.find(
    (candidate: Array<unknown>): boolean => {
      return candidate[1] === res;
    },
  );

  return call ? call[2] : undefined;
}

/*
 * Runs the route's middleware chain from index 1 (index 0 only populates
 * the session fields the principal sets directly) as `principal`, and says
 * what this call answered: its JSON, or the error it answered with or
 * handed on.
 */
async function callRoute(data: {
  uri: string;
  principal: Principal;
  body: JSONObject;
}): Promise<CallResult> {
  const route: RecordedRoute = findRoute(data.uri);

  /*
   * The props are read per call, so two principals' calls can overlap:
   * each request carries its own, and getDatabaseCommonInteractionProps
   * answers from it.
   */
  const req: ExpressRequest = {
    ...data.principal.request,
    principalProps: data.principal.databaseProps,
    body: data.body,
    params: {},
    query: {},
    headers: { "user-agent": "jest-agent" },
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    setHeader: (): void => {
      // no-op
    },
    send: (): void => {
      // no-op
    },
    status: jest.fn().mockReturnThis(),
    json: jest.fn(),
  } as unknown as ExpressResponse;

  let handedOn: unknown = undefined;

  for (let index: number = 1; index < route.handlers.length; index++) {
    const handler: RouterFunction | undefined = route.handlers[index];

    if (!handler) {
      break;
    }

    const step: { calledNext: boolean; error: unknown } = {
      calledNext: false,
      error: undefined,
    };

    const next: NextFunction = ((error?: unknown): void => {
      step.calledNext = true;
      step.error = error;
    }) as unknown as NextFunction;

    await handler(req, res, next);

    if (step.error) {
      handedOn = step.error;
      break;
    }

    if (!step.calledNext) {
      break;
    }
  }

  return {
    json: sentOn(Response.sendJsonObjectResponse, res) as
      | JSONObject
      | undefined,
    error: sentOn(Response.sendErrorResponse, res) || handedOn,
  };
}

// --- The two routes -------------------------------------------------------

interface ReadSpy {
  mock: { calls: Array<Array<unknown>> };
  mockImplementation: (
    implementation: (request: JSONObject) => Promise<Array<JSONObject>>,
  ) => unknown;
}

interface AnalyticsRoute {
  name: string;
  uri: string;
  namespacePrefix: string;
  service: unknown;
  readMethods: Record<ChartType, string>;
  // A request every chart type takes, for one hour.
  body: (chartType: ChartType) => JSONObject;
  // What the read answers on its `readNumber`th call, told apart by it.
  answer: (chartType: ChartType, readNumber: number) => Array<JSONObject>;
  // Changes to the request that ask for a different answer.
  variations: Array<[string, JSONObject]>;
}

const HOUR: JSONObject = {
  startTime: "2026-11-19T09:00:00.000Z",
  endTime: "2026-11-19T10:00:00.000Z",
};

// The same hour asked for a few seconds later: the same 15 second slot.
const HOUR_FIVE_SECONDS_LATER: JSONObject = {
  startTime: "2026-11-19T09:00:05.000Z",
  endTime: "2026-11-19T10:00:05.000Z",
};

// The hour asked for in the next 15 second slot.
const HOUR_NEXT_SLOT: JSONObject = {
  startTime: "2026-11-19T09:00:15.000Z",
  endTime: "2026-11-19T10:00:15.000Z",
};

const DAY: JSONObject = {
  startTime: "2026-11-18T10:00:00.000Z",
  endTime: "2026-11-19T10:00:00.000Z",
};

// The same day asked for 20 seconds later: the same minute.
const DAY_TWENTY_SECONDS_LATER: JSONObject = {
  startTime: "2026-11-18T10:00:20.000Z",
  endTime: "2026-11-19T10:00:20.000Z",
};

const SERVICE_A: string = "1b6f0b3e-7a4c-4d8e-9f10-2a3b4c5d6e7f";
const SERVICE_B: string = "2c7a1c4f-8b5d-4e9f-a021-3b4c5d6e7f80";

const TRACES: AnalyticsRoute = {
  name: "traces",
  uri: "/telemetry/traces/analytics",
  namespacePrefix: "telemetry-traces-analytics",
  service: TraceAggregationService,
  readMethods: {
    timeseries: "getAnalyticsTimeseries",
    toplist: "getAnalyticsTopList",
    table: "getAnalyticsTable",
  },
  body: (chartType: ChartType): JSONObject => {
    return {
      ...HOUR,
      chartType,
      metric: "p95Duration",
      groupBy: ["primaryEntityId"],
    };
  },
  answer: (chartType: ChartType, readNumber: number): Array<JSONObject> => {
    if (chartType === "timeseries") {
      return [
        {
          time: "2026-11-19 09:00:00",
          value: 182.25 + readNumber,
          groupValues: { primaryEntityId: "checkout" },
        },
      ];
    }

    if (chartType === "toplist") {
      return [
        { value: "checkout", metricValue: 1250.75 + readNumber, count: 9 },
      ];
    }

    return [
      {
        groupValues: { primaryEntityId: "checkout" },
        count: 9 + readNumber,
        errorCount: 1,
        avgDurationMs: 3.5,
        p50DurationMs: 2,
        p90DurationMs: 5,
        p95DurationMs: 6,
        p99DurationMs: 9,
        minDurationMs: 1,
        maxDurationMs: 12,
      },
    ];
  },
  variations: [
    ["another metric", { metric: "count" }],
    ["another dimension", { groupBy: ["http.route"] }],
    ["a second dimension", { groupBy: ["primaryEntityId", "http.route"] }],
    ["a limit", { limit: 5 }],
    ["another limit", { limit: 6 }],
    ["a table order", { tableSort: { column: "p99", direction: "desc" } }],
    ["the other direction", { tableSort: { column: "p99", direction: "asc" } }],
    ["a bucket size", { bucketSizeInMinutes: 5 }],
    ["a reader's zone", { timezone: "Europe/Berlin" }],
    ["a service", { serviceIds: [SERVICE_A] }],
    ["another service", { serviceIds: [SERVICE_B] }],
    ["a service left out", { excludedServiceIds: [SERVICE_A] }],
    ["a status", { statusCodes: [2] }],
    ["a span kind", { spanKinds: ["SPAN_KIND_SERVER"] }],
    ["a span name", { spanNames: ["GET /api/v1/orders"] }],
    ["a name search", { nameSearchText: "orders" }],
    ["exception spans only", { hasException: true }],
    ["no exception spans", { hasException: false }],
    ["an attribute", { attributes: { "http.route": "/api/v1/orders" } }],
    ["an entity key", { entityKeys: ["k8s.pod:checkout-7f9"] }],
    ["a trace", { traceIds: ["4bf92f3577b34da6a3ce929d0e0e4736"] }],
  ],
};

const LOGS: AnalyticsRoute = {
  name: "logs",
  uri: "/telemetry/logs/analytics",
  namespacePrefix: "telemetry-logs-analytics",
  service: LogAggregationService,
  readMethods: {
    timeseries: "getAnalyticsTimeseries",
    toplist: "getAnalyticsTopList",
    table: "getAnalyticsTable",
  },
  body: (chartType: ChartType): JSONObject => {
    return {
      ...HOUR,
      chartType,
      aggregation: "count",
      groupBy: ["severityText"],
    };
  },
  answer: (chartType: ChartType, readNumber: number): Array<JSONObject> => {
    if (chartType === "timeseries") {
      return [
        {
          time: "2026-11-19 09:00:00",
          count: 182 + readNumber,
          groupValues: { severityText: "Error" },
        },
      ];
    }

    if (chartType === "toplist") {
      return [{ value: "Error", count: 182 + readNumber }];
    }

    return [
      { groupValues: { severityText: "Error" }, count: 182 + readNumber },
    ];
  },
  variations: [
    [
      "another aggregation",
      { aggregation: "unique", aggregationField: "user.id" },
    ],
    [
      "an aggregation of another attribute",
      { aggregation: "unique", aggregationField: "session.id" },
    ],
    ["another dimension", { groupBy: ["primaryEntityId"] }],
    ["a limit", { limit: 5 }],
    ["a bucket size", { bucketSizeInMinutes: 5 }],
    ["a reader's zone", { timezone: "Europe/Berlin" }],
    ["a service", { serviceIds: [SERVICE_A] }],
    ["a service left out", { excludedServiceIds: [SERVICE_A] }],
    ["a severity", { severityTexts: ["Error"] }],
    ["a severity left out", { excludedSeverityTexts: ["Debug"] }],
    ["a body search", { bodySearchText: "timeout" }],
    ["another body search", { bodySearchText: "timed out" }],
    ["a trace", { traceIds: ["4bf92f3577b34da6a3ce929d0e0e4736"] }],
    ["a span", { spanIds: ["00f067aa0ba902b7"] }],
    ["a session", { sessionIds: ["session-1"] }],
    ["an attribute", { attributes: { region: "eu-west-1" } }],
    ["an entity key", { entityKeys: ["k8s.pod:checkout-7f9"] }],
  ],
};

// --- The cache ------------------------------------------------------------

interface KeptAnswer {
  namespace: string;
  key: string;
  value: JSONObject;
  expiresInSeconds: number | undefined;
}

const kept: Map<string, KeptAnswer> = new Map<string, KeptAnswer>();

// What GlobalCache holds, as Redis would: JSON text, read back as new objects.
function keepAnswersInMemory(): void {
  jest
    .spyOn(GlobalCache, "getJSONObject")
    .mockImplementation(
      async (namespace: string, key: string): Promise<JSONObject | null> => {
        const answer: KeptAnswer | undefined = kept.get(`${namespace}|${key}`);

        return answer
          ? (JSON.parse(JSON.stringify(answer.value)) as JSONObject)
          : null;
      },
    );

  jest
    .spyOn(GlobalCache, "setJSON")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: JSONObject,
        options: { expiresInSeconds?: number | undefined },
      ): Promise<void> => {
        kept.set(`${namespace}|${key}`, {
          namespace,
          key,
          value: JSON.parse(JSON.stringify(value)) as JSONObject,
          expiresInSeconds: options?.expiresInSeconds,
        });
      },
    );
}

function keptAnswers(): Array<KeptAnswer> {
  return Array.from(kept.values());
}

/*
 * Each principal's read scope, by user: what TelemetryReadAccess.getScope
 * answers for them (it is what both routes narrow their reads by).
 */
const scopes: Map<string, TelemetryReadScope> = new Map<
  string,
  TelemetryReadScope
>();

function withScope(principal: Principal, scope: TelemetryReadScope): Principal {
  scopes.set(principal.databaseProps.userId!.toString(), scope);
  return principal;
}

/*
 * Loaded once, lazily: TelemetryAPI calls Express.getRouter() at module
 * scope, and a static import would run the mock factory before
 * `telemetryRouter` is initialised. Both routes' blocks read the routes it
 * registered.
 */
beforeAll(() => {
  recordedRoutes.length = 0;
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  require("../../../Server/API/TelemetryAPI");
});

describe.each([TRACES, LOGS])(
  "POST $uri keeps its answer for the window's snapped slot (#12265)",
  (route: AnalyticsRoute) => {
    let viewer: Principal;
    let projectId: ObjectID;
    let reads: Record<ChartType, ReadSpy>;
    // How many reads this test has made, across chart types.
    const counter: { reads: number } = { reads: 0 };

    beforeEach(() => {
      jest.clearAllMocks();
      kept.clear();
      scopes.clear();
      counter.reads = 0;

      projectId = ObjectID.generate();
      viewer = buildViewer(projectId);

      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockImplementation(
          async (
            req: ExpressRequest,
          ): Promise<DatabaseCommonInteractionProps> => {
            return (
              req as unknown as {
                principalProps: DatabaseCommonInteractionProps;
              }
            ).principalProps;
          },
        );

      jest
        .spyOn(TelemetryReadAccess, "getScope")
        .mockImplementation(
          async (
            _modelType: unknown,
            props: DatabaseCommonInteractionProps,
          ): Promise<TelemetryReadScope> => {
            return (
              scopes.get(props.userId?.toString() || "") ||
              TelemetryReadScopeUtil.getUnrestrictedScope()
            );
          },
        );

      keepAnswersInMemory();

      reads = {} as Record<ChartType, ReadSpy>;

      for (const chartType of CHART_TYPES) {
        const spy: ReadSpy = jest.spyOn(
          route.service as Record<string, never>,
          route.readMethods[chartType] as never,
        ) as unknown as ReadSpy;

        spy.mockImplementation(async (): Promise<Array<JSONObject>> => {
          counter.reads++;
          return route.answer(chartType, counter.reads);
        });

        reads[chartType] = spy;
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
      SingleFlight.clear();
    });

    function readCount(): number {
      return CHART_TYPES.reduce((total: number, chartType: ChartType) => {
        return total + reads[chartType].mock.calls.length;
      }, 0);
    }

    function readRequest(chartType: ChartType, index: number): JSONObject {
      return reads[chartType].mock.calls[index]?.[0] as JSONObject;
    }

    test.each(CHART_TYPES)(
      "%s: an identical request in the same slot is answered without a read, as the read answered it",
      async (chartType: ChartType) => {
        const first: CallResult = await callRoute({
          uri: route.uri,
          principal: viewer,
          body: route.body(chartType),
        });

        expect(first.error).toBeUndefined();
        expect(first.json).toEqual({ data: route.answer(chartType, 1) });
        expect(reads[chartType].mock.calls).toHaveLength(1);

        // Kept under the chart type's namespace, by project, for 15 seconds.
        expect(keptAnswers()).toEqual([
          {
            namespace: `${route.namespacePrefix}-${chartType}`,
            key: expect.stringMatching(
              new RegExp(`^${projectId.toString()}:[0-9a-f]{64}$`),
            ),
            value: { data: route.answer(chartType, 1) },
            expiresInSeconds: 15,
          },
        ]);

        const second: CallResult = await callRoute({
          uri: route.uri,
          principal: viewer,
          body: { ...route.body(chartType), ...HOUR_FIVE_SECONDS_LATER },
        });

        expect(second.error).toBeUndefined();
        expect(second.json).toEqual(first.json);
        expect(readCount()).toBe(1);
      },
    );

    test.each(CHART_TYPES)(
      "%s: the window's next slot reads again",
      async (chartType: ChartType) => {
        await callRoute({
          uri: route.uri,
          principal: viewer,
          body: route.body(chartType),
        });

        const next: CallResult = await callRoute({
          uri: route.uri,
          principal: viewer,
          body: { ...route.body(chartType), ...HOUR_NEXT_SLOT },
        });

        expect(readCount()).toBe(2);
        expect(next.json).toEqual({ data: route.answer(chartType, 2) });
        expect(
          (readRequest(chartType, 1)["startTime"] as Date).toISOString(),
        ).toBe(HOUR_NEXT_SLOT["startTime"]);
      },
    );

    test("a day's window is kept for 30 seconds and shared within its minute", async () => {
      const first: CallResult = await callRoute({
        uri: route.uri,
        principal: viewer,
        body: { ...route.body("timeseries"), ...DAY },
      });

      expect(
        keptAnswers().map((answer: KeptAnswer) => {
          return answer.expiresInSeconds;
        }),
      ).toEqual([30]);

      const second: CallResult = await callRoute({
        uri: route.uri,
        principal: viewer,
        body: { ...route.body("timeseries"), ...DAY_TWENTY_SECONDS_LATER },
      });

      expect(second.json).toEqual(first.json);
      expect(readCount()).toBe(1);
    });

    test("a chart type never answers another's request", async () => {
      for (const chartType of CHART_TYPES) {
        const result: CallResult = await callRoute({
          uri: route.uri,
          principal: viewer,
          body: route.body(chartType),
        });

        expect(result.json?.["data"]).toEqual(
          route.answer(chartType, CHART_TYPES.indexOf(chartType) + 1),
        );
      }

      expect(readCount()).toBe(3);
      expect(
        keptAnswers()
          .map((answer: KeptAnswer) => {
            return answer.namespace;
          })
          .sort(),
      ).toEqual(
        CHART_TYPES.map((chartType: ChartType) => {
          return `${route.namespacePrefix}-${chartType}`;
        }).sort(),
      );
    });

    test.each(route.variations)(
      "a request with %s reads again, and is answered by its own read",
      async (_label: string, change: JSONObject) => {
        for (const chartType of CHART_TYPES) {
          kept.clear();
          counter.reads = 0;
          jest.clearAllMocks();

          await callRoute({
            uri: route.uri,
            principal: viewer,
            body: route.body(chartType),
          });

          const changed: CallResult = await callRoute({
            uri: route.uri,
            principal: viewer,
            body: { ...route.body(chartType), ...change },
          });

          expect(changed.error).toBeUndefined();
          expect(reads[chartType].mock.calls).toHaveLength(2);
          expect(changed.json?.["data"]).toEqual(route.answer(chartType, 2));
          expect(keptAnswers()).toHaveLength(2);
        }
      },
    );

    test("a reader with a narrower read scope never gets a wider reader's answer, nor the other way round", async () => {
      const wide: Principal = viewer;
      const narrow: Principal = withScope(buildViewer(projectId), {
        readableIds: [SERVICE_A],
        blockedIds: [],
      });
      const blocked: Principal = withScope(buildViewer(projectId), {
        readableIds: null,
        blockedIds: [SERVICE_B],
      });
      const none: Principal = withScope(buildViewer(projectId), {
        readableIds: [],
        blockedIds: [],
      });

      const body: JSONObject = route.body("timeseries");

      const answers: Array<JSONObject | undefined> = [];

      for (const principal of [wide, narrow, blocked, none]) {
        answers.push(
          (await callRoute({ uri: route.uri, principal, body })).json,
        );
      }

      // Each read its own, narrowed to what its reader may read.
      expect(readCount()).toBe(4);
      expect(readRequest("timeseries", 0)["serviceIds"]).toBeUndefined();
      expect(
        (readRequest("timeseries", 1)["serviceIds"] as Array<ObjectID>).map(
          (id: ObjectID) => {
            return id.toString();
          },
        ),
      ).toEqual([SERVICE_A]);
      expect(
        (
          readRequest("timeseries", 2)["excludedServiceIds"] as Array<ObjectID>
        ).map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([SERVICE_B]);
      expect(
        (readRequest("timeseries", 3)["serviceIds"] as Array<ObjectID>).map(
          (id: ObjectID) => {
            return id.toString();
          },
        ),
      ).toEqual([TelemetryReadScopeUtil.NO_RESOURCE_ID]);

      expect(
        new Set(
          keptAnswers().map((answer: KeptAnswer) => {
            return answer.key;
          }),
        ).size,
      ).toBe(4);

      // Asked again, each is answered from its own slot.
      for (const [index, principal] of [
        wide,
        narrow,
        blocked,
        none,
      ].entries()) {
        const again: CallResult = await callRoute({
          uri: route.uri,
          principal,
          body,
        });

        expect(again.json).toEqual(answers[index]);
        expect(again.json?.["data"]).toEqual(
          route.answer("timeseries", index + 1),
        );
      }

      expect(readCount()).toBe(4);
    });

    test("another project's identical request reads its own", async () => {
      const otherProject: ObjectID = ObjectID.generate();

      await callRoute({
        uri: route.uri,
        principal: viewer,
        body: route.body("table"),
      });

      const other: CallResult = await callRoute({
        uri: route.uri,
        principal: buildViewer(otherProject),
        body: route.body("table"),
      });

      expect(readCount()).toBe(2);
      expect(other.json?.["data"]).toEqual(route.answer("table", 2));
      expect(
        keptAnswers()
          .map((answer: KeptAnswer) => {
            return answer.key.split(":")[0];
          })
          .sort(),
      ).toEqual([projectId.toString(), otherProject.toString()].sort());
    });

    test("a read that fails is not kept, and the next request reads again", async () => {
      const failure: Error = new Error(
        "Code: 159. DB::Exception: Timeout exceeded: elapsed 30 seconds",
      );

      reads.toplist.mockImplementation(async (): Promise<Array<JSONObject>> => {
        counter.reads++;

        if (counter.reads === 1) {
          throw failure;
        }

        return route.answer("toplist", counter.reads);
      });

      const failed: CallResult = await callRoute({
        uri: route.uri,
        principal: viewer,
        body: route.body("toplist"),
      });

      expect(failed.error).toBe(failure);
      expect(failed.json).toBeUndefined();
      expect(keptAnswers()).toEqual([]);

      const retried: CallResult = await callRoute({
        uri: route.uri,
        principal: viewer,
        body: route.body("toplist"),
      });

      expect(retried.json).toEqual({ data: route.answer("toplist", 2) });
      expect(readCount()).toBe(2);
    });

    test("identical requests at the same time share one read, even with no Redis", async () => {
      jest
        .spyOn(GlobalCache, "getJSONObject")
        .mockRejectedValue(new DatabaseNotConnectedException());
      jest
        .spyOn(GlobalCache, "setJSON")
        .mockRejectedValue(new DatabaseNotConnectedException());

      let release: () => void = (): void => {
        // set below
      };
      const released: Promise<void> = new Promise<void>(
        (resolve: () => void) => {
          release = resolve;
        },
      );

      reads.table.mockImplementation(async (): Promise<Array<JSONObject>> => {
        counter.reads++;
        const answer: Array<JSONObject> = route.answer("table", counter.reads);
        await released;
        return answer;
      });

      // Who has asked for a slot's read: run is generic, so only its calls are typed.
      const flights: { mock: { calls: Array<Array<unknown>> } } = jest.spyOn(
        SingleFlight,
        "run",
      );

      // Two readers in the project, a few seconds apart in the same slot.
      const calls: Promise<Array<PromiseSettledResult<CallResult>>> =
        Promise.allSettled([
          callRoute({
            uri: route.uri,
            principal: viewer,
            body: route.body("table"),
          }),
          callRoute({
            uri: route.uri,
            principal: buildViewer(projectId),
            body: { ...route.body("table"), ...HOUR_FIVE_SECONDS_LATER },
          }),
        ]);

      // Both have asked for the slot's read before it answers.
      let flightKeys: Array<unknown> = [];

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

        flightKeys = flights.mock.calls.map((call: Array<unknown>) => {
          return call[0];
        });
      } finally {
        release();
      }

      const results: Array<CallResult> = (await calls).map(
        (outcome: PromiseSettledResult<CallResult>): CallResult => {
          if (outcome.status === "rejected") {
            throw outcome.reason;
          }

          return outcome.value;
        },
      );

      expect(flightKeys).toHaveLength(2);
      expect(flightKeys[1]).toBe(flightKeys[0]);
      expect(reads.table.mock.calls).toHaveLength(1);
      expect(results[0]!.json).toEqual({ data: route.answer("table", 1) });
      expect(results[1]!.json).toEqual(results[0]!.json);

      // Nothing was kept, so the next request reads again.
      await callRoute({
        uri: route.uri,
        principal: viewer,
        body: route.body("table"),
      });

      expect(reads.table.mock.calls).toHaveLength(2);
    });

    test("a chart of day bars keeps the zone its bars were cut in", async () => {
      const body: JSONObject = {
        ...route.body("timeseries"),
        startTime: "2026-11-12T10:00:00.000Z",
        endTime: "2026-11-19T10:00:00.000Z",
        bucketSizeInMinutes: 1440,
        timezone: "Europe/Berlin",
      };

      const first: CallResult = await callRoute({
        uri: route.uri,
        principal: viewer,
        body,
      });

      expect(first.json).toEqual({
        data: route.answer("timeseries", 1),
        bucketTimezone: "Europe/Berlin",
      });

      const second: CallResult = await callRoute({
        uri: route.uri,
        principal: viewer,
        body,
      });

      expect(second.json).toEqual(first.json);
      expect(readCount()).toBe(1);
      expect(keptAnswers()[0]?.expiresInSeconds).toBe(60);
    });
  },
);
