import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import CommonAPI from "../../../Server/API/CommonAPI";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import ExceptionAggregationService from "../../../Server/Services/ExceptionAggregationService";
import LogAggregationService from "../../../Server/Services/LogAggregationService";
import MetricAggregationService from "../../../Server/Services/MetricAggregationService";
import TraceAggregationService from "../../../Server/Services/TraceAggregationService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import ResourceFacetPlanner from "../../../Server/Utils/Telemetry/ResourceFacetPlanner";
import SnappedWindowCache from "../../../Server/Utils/Telemetry/SnappedWindowCache";
import TelemetryReadAccess from "../../../Server/Utils/Telemetry/TelemetryReadAccess";
import TelemetryReadScopeUtil from "../../../Server/Utils/Telemetry/TelemetryReadScope";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";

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

async function runRoute(
  route: RecordedRoute,
  req: ExpressRequest,
): Promise<unknown> {
  const res: ExpressResponse = {} as ExpressResponse;

  for (let i: number = 1; i < route.handlers.length; i++) {
    const handler: RouterFunction = route.handlers[i]!;
    const step: { nextCalled: boolean; thrown: unknown } = {
      nextCalled: false,
      thrown: undefined,
    };

    const next: NextFunction = (err?: unknown): void => {
      if (err !== undefined) {
        step.thrown = err;
        return;
      }
      step.nextCalled = true;
    };

    await handler(req, res, next);

    if (step.thrown !== undefined) {
      return step.thrown;
    }

    const isLast: boolean = i === route.handlers.length - 1;
    if (!isLast && !step.nextCalled) {
      return undefined;
    }
  }

  return undefined;
}

function buildRequest(projectId: ObjectID, body: JSONObject): ExpressRequest {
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

  const tenantAccess: UserTenantAccessPermission = {
    projectId: projectId,
    permissions: userPermissions,
    _type: "UserTenantAccessPermission",
  };

  const map: Dictionary<UserTenantAccessPermission> = {
    [projectId.toString()]: tenantAccess,
  };

  return {
    body,
    params: {},
    query: {},
    headers: {
      tenantid: projectId.toString(),
      "user-agent": "jest-agent",
    },
    userType: UserType.User,
    tenantId: projectId,
    userAuthorization: {
      userId: ObjectID.generate(),
      email: "user@example.com",
      name: "User",
      isMasterAdmin: false,
      userType: UserType.User,
    },
    userTenantAccessPermission: map,
  } as unknown as ExpressRequest;
}

describe("SnappedWindowCache", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("scales bucket size and TTL with window duration", () => {
    const end: Date = new Date("2026-06-15T12:00:00.000Z");

    expect(
      SnappedWindowCache.getBucketForWindow(
        new Date(end.getTime() - 15 * 60 * 1000),
        end,
      ),
    ).toEqual({ bucketMs: 15_000, ttlSeconds: 15 });

    expect(
      SnappedWindowCache.getBucketForWindow(
        new Date(end.getTime() - 60 * 60 * 1000),
        end,
      ),
    ).toEqual({ bucketMs: 15_000, ttlSeconds: 15 });

    expect(
      SnappedWindowCache.getBucketForWindow(
        new Date(end.getTime() - 6 * 60 * 60 * 1000),
        end,
      ),
    ).toEqual({ bucketMs: 60_000, ttlSeconds: 30 });

    expect(
      SnappedWindowCache.getBucketForWindow(
        new Date(end.getTime() - 3 * 24 * 60 * 60 * 1000),
        end,
      ),
    ).toEqual({ bucketMs: 120_000, ttlSeconds: 45 });

    expect(
      SnappedWindowCache.getBucketForWindow(
        new Date(end.getTime() - 7 * 24 * 60 * 60 * 1000),
        end,
      ),
    ).toEqual({ bucketMs: 300_000, ttlSeconds: 60 });

    expect(SnappedWindowCache.getBucketForWindow(undefined, undefined)).toEqual(
      { bucketMs: 15_000, ttlSeconds: 15 },
    );
  });

  test("stableSerialize snaps nested Dates (including inside InBetween) and preserves QueryOperator distinctions", () => {
    const t1Start: Date = new Date("2026-06-15T11:00:02.123Z");
    const t1End: Date = new Date("2026-06-15T12:00:02.123Z");
    const t2Start: Date = new Date("2026-06-15T11:00:11.987Z");
    const t2End: Date = new Date("2026-06-15T12:00:11.987Z");

    const key1: string = SnappedWindowCache.stableSerialize(
      {
        b: 2,
        a: 1,
        range: new InBetween(t1Start, t1End),
        op: new EqualTo("error"),
      },
      15_000,
    );
    const key2: string = SnappedWindowCache.stableSerialize(
      {
        a: 1,
        op: new EqualTo("error"),
        range: new InBetween(t2Start, t2End),
        b: 2,
      },
      15_000,
    );

    expect(key1).toBe(key2);
    expect(key1).toContain("2026-06-15T11:00:00.000Z");
    expect(key1).toContain("2026-06-15T12:00:00.000Z");

    // EqualTo vs NotEqual and Includes vs IncludesNone MUST produce distinct keys.
    const eqKey: string = SnappedWindowCache.stableSerialize(
      { op: new EqualTo("prod") },
      15_000,
    );
    const neqKey: string = SnappedWindowCache.stableSerialize(
      { op: new NotEqual("prod") },
      15_000,
    );
    expect(eqKey).not.toBe(neqKey);

    const incKey: string = SnappedWindowCache.stableSerialize(
      { op: new Includes(["a", "b"]) },
      15_000,
    );
    const incNoneKey: string = SnappedWindowCache.stableSerialize(
      { op: new IncludesNone(["a", "b"]) },
      15_000,
    );
    expect(incKey).not.toBe(incNoneKey);

    // Set and Map values serialize deterministically.
    const mapKey1: string = SnappedWindowCache.stableSerialize({
      set: new Set(["x", "y"]),
      map: new Map([
        ["b", 2],
        ["a", 1],
      ]),
    });
    const mapKey2: string = SnappedWindowCache.stableSerialize({
      set: new Set(["x", "y"]),
      map: new Map([
        ["a", 1],
        ["b", 2],
      ]),
    });
    expect(mapKey1).toBe(mapKey2);
  });

  test("getOrCompute coalesces concurrent misses with SingleFlight and honors shouldCache", async () => {
    const store: Map<string, JSONObject> = new Map<string, JSONObject>();
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(
        async (ns: string, key: string): Promise<JSONObject | null> => {
          return store.get(`${ns}:${key}`) || null;
        },
      );
    const setSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GlobalCache, "setJSON")
      .mockImplementation(
        async (ns: string, key: string, value: JSONObject): Promise<void> => {
          store.set(`${ns}:${key}`, value);
        },
      );

    let release!: () => void;
    const gate: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    const work: jest.Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        await gate;
        return { ok: true };
      },
    );

    const p1: Promise<JSONObject> = SnappedWindowCache.getOrCompute({
      namespace: "test-ns",
      key: "same-key",
      ttlSeconds: 15,
      work,
    });
    const p2: Promise<JSONObject> = SnappedWindowCache.getOrCompute({
      namespace: "test-ns",
      key: "same-key",
      ttlSeconds: 15,
      work,
    });

    release();
    const [r1, r2]: [JSONObject, JSONObject] = await Promise.all([p1, p2]);
    expect(r1).toEqual({ ok: true });
    expect(r2).toEqual({ ok: true });
    expect(work).toHaveBeenCalledTimes(1);
    expect(setSpy).toHaveBeenCalledTimes(1);

    // Subsequent call hits Redis cache without invoking work.
    const r3: JSONObject = await SnappedWindowCache.getOrCompute({
      namespace: "test-ns",
      key: "same-key",
      ttlSeconds: 15,
      work,
    });
    expect(r3).toEqual({ ok: true });
    expect(work).toHaveBeenCalledTimes(1);

    // When shouldCache returns false, result is returned but NOT written to Redis.
    const uncachedWork: jest.Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        return { timedOutFacets: ["service"] };
      },
    );
    const uncachedResult: JSONObject = await SnappedWindowCache.getOrCompute({
      namespace: "test-ns",
      key: "partial-key",
      ttlSeconds: 15,
      work: uncachedWork,
      shouldCache: (res: JSONObject): boolean => {
        return !(
          Array.isArray(res["timedOutFacets"]) &&
          res["timedOutFacets"].length > 0
        );
      },
    });
    expect(uncachedResult).toEqual({ timedOutFacets: ["service"] });
    expect(setSpy).toHaveBeenCalledTimes(1);
  });
});

describe("TelemetryAPI snapped-window Redis + SingleFlight caching", () => {
  let store: Map<string, JSONObject>;
  let projectId: ObjectID;

  beforeAll(async () => {
    await import("../../../Server/API/TelemetryAPI");
  });

  beforeEach(() => {
    jest.clearAllMocks();
    store = new Map<string, JSONObject>();
    projectId = ObjectID.generate();

    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(
        async (ns: string, key: string): Promise<JSONObject | null> => {
          return store.get(`${ns}:${key}`) || null;
        },
      );
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockImplementation(
        async (ns: string, key: string, value: JSONObject): Promise<void> => {
          store.set(`${ns}:${key}`, value);
        },
      );
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockImplementation(
        async (
          req: ExpressRequest,
        ): Promise<DatabaseCommonInteractionProps> => {
          return {
            tenantId: (req as unknown as { tenantId: ObjectID }).tenantId,
            userId: ObjectID.generate(),
          };
        },
      );
    jest
      .spyOn(TelemetryReadAccess, "getScope")
      .mockResolvedValue(TelemetryReadScopeUtil.getUnrestrictedScope());
    jest.spyOn(TelemetryReadAccess, "getServiceFilter").mockResolvedValue({});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("POST /telemetry/logs/histogram shares a snapped cache slot for timestamps within the same 15s bucket", async () => {
    const getHistogramSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(LogAggregationService, "getHistogram")
      .mockResolvedValue([
        { time: "2026-06-15T11:00:00.000Z", severityText: "ERROR", count: 7 },
      ]);

    const route: RecordedRoute = findRoute("/telemetry/logs/histogram");

    await runRoute(
      route,
      buildRequest(projectId, {
        startTime: "2026-06-15T11:00:02.100Z",
        endTime: "2026-06-15T12:00:02.100Z",
        bucketSizeInMinutes: 5,
      }),
    );
    await runRoute(
      route,
      buildRequest(projectId, {
        startTime: "2026-06-15T11:00:09.900Z",
        endTime: "2026-06-15T12:00:09.900Z",
        bucketSizeInMinutes: 5,
      }),
    );

    expect(getHistogramSpy).toHaveBeenCalledTimes(1);
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledTimes(2);
  });

  test("POST /telemetry/traces/histogram isolates cache slots across different service filters", async () => {
    const getHistogramSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(TraceAggregationService, "getHistogram")
      .mockResolvedValue([]);

    const route: RecordedRoute = findRoute("/telemetry/traces/histogram");
    const serviceA: ObjectID = ObjectID.generate();
    const serviceB: ObjectID = ObjectID.generate();

    jest
      .spyOn(TelemetryReadAccess, "getScope")
      .mockResolvedValueOnce({
        readableIds: [serviceA.toString()],
        blockedIds: [],
      })
      .mockResolvedValueOnce({
        readableIds: [serviceB.toString()],
        blockedIds: [],
      });

    await runRoute(
      route,
      buildRequest(projectId, {
        startTime: "2026-06-15T11:00:02.000Z",
        endTime: "2026-06-15T12:00:02.000Z",
      }),
    );
    await runRoute(
      route,
      buildRequest(projectId, {
        startTime: "2026-06-15T11:00:04.000Z",
        endTime: "2026-06-15T12:00:04.000Z",
      }),
    );

    expect(getHistogramSpy).toHaveBeenCalledTimes(2);
  });

  test("POST /telemetry/logs/facets caches clean results across snapped windows and skips caching when a facet times out", async () => {
    const clickhouseTimeoutError: Error & { code?: string } = Object.assign(
      new Error("Timeout exceeded (TIMEOUT_EXCEEDED)"),
      { code: "159" },
    );
    const getFacetValuesSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(LogAggregationService, "getFacetValues")
      .mockResolvedValueOnce([{ value: "ERROR", count: 4 }])
      .mockRejectedValueOnce(clickhouseTimeoutError);

    const route: RecordedRoute = findRoute("/telemetry/logs/facets");

    // Clean response -> cached across jitter in the same 15s bucket.
    await runRoute(
      route,
      buildRequest(projectId, {
        facetKeys: ["severityText"],
        startTime: "2026-06-15T11:00:01.000Z",
        endTime: "2026-06-15T12:00:01.000Z",
      }),
    );
    await runRoute(
      route,
      buildRequest(projectId, {
        facetKeys: ["severityText"],
        startTime: "2026-06-15T11:00:12.000Z",
        endTime: "2026-06-15T12:00:12.000Z",
      }),
    );
    expect(getFacetValuesSpy).toHaveBeenCalledTimes(1);

    // Timed-out response on a different window -> NOT cached.
    const cacheSizeBeforeTimeout: number = store.size;
    await runRoute(
      route,
      buildRequest(projectId, {
        facetKeys: ["severityText"],
        startTime: "2026-06-15T10:00:01.000Z",
        endTime: "2026-06-15T11:00:01.000Z",
      }),
    );
    expect(store.size).toBe(cacheSizeBeforeTimeout);
  });

  test("POST /telemetry/traces/facets, /exceptions/histogram, /exceptions/facets, and /metrics/facets all reuse snapped cache slots", async () => {
    jest.spyOn(ResourceFacetPlanner, "listResourceFacets").mockResolvedValue({
      byFacet: {},
      hasAny: false,
    });
    const traceSampleSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(TraceAggregationService, "getFacetValuesFromSample")
      .mockResolvedValue({ kind: [{ value: "SPAN_KIND_SERVER", count: 3 }] });
    const excHistSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ExceptionAggregationService, "getHistogram")
      .mockResolvedValue([]);
    const excFacetSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ExceptionAggregationService, "getFacetValues")
      .mockResolvedValue([{ value: "TypeError", count: 2 }]);
    const metricFacetSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(MetricAggregationService, "getFacetValues")
      .mockResolvedValue([{ value: "http.requests", count: 10 }]);

    const w1: JSONObject = {
      startTime: "2026-06-15T11:00:01.000Z",
      endTime: "2026-06-15T12:00:01.000Z",
    };
    const w2: JSONObject = {
      startTime: "2026-06-15T11:00:10.000Z",
      endTime: "2026-06-15T12:00:10.000Z",
    };

    const traceFacetsRoute: RecordedRoute = findRoute(
      "/telemetry/traces/facets",
    );
    await runRoute(
      traceFacetsRoute,
      buildRequest(projectId, { ...w1, facetKeys: ["kind"] }),
    );
    await runRoute(
      traceFacetsRoute,
      buildRequest(projectId, { ...w2, facetKeys: ["kind"] }),
    );
    expect(traceSampleSpy).toHaveBeenCalledTimes(1);

    const excHistRoute: RecordedRoute = findRoute(
      "/telemetry/exceptions/histogram",
    );
    await runRoute(excHistRoute, buildRequest(projectId, w1));
    await runRoute(excHistRoute, buildRequest(projectId, w2));
    expect(excHistSpy).toHaveBeenCalledTimes(1);

    const excFacetsRoute: RecordedRoute = findRoute(
      "/telemetry/exceptions/facets",
    );
    await runRoute(
      excFacetsRoute,
      buildRequest(projectId, { ...w1, facetKeys: ["exceptionType"] }),
    );
    await runRoute(
      excFacetsRoute,
      buildRequest(projectId, { ...w2, facetKeys: ["exceptionType"] }),
    );
    expect(excFacetSpy).toHaveBeenCalledTimes(1);

    const metricFacetsRoute: RecordedRoute = findRoute(
      "/telemetry/metrics/facets",
    );
    await runRoute(
      metricFacetsRoute,
      buildRequest(projectId, { ...w1, facetKeys: ["name"] }),
    );
    await runRoute(
      metricFacetsRoute,
      buildRequest(projectId, { ...w2, facetKeys: ["name"] }),
    );
    expect(metricFacetSpy).toHaveBeenCalledTimes(1);
  });
});
