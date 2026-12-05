import CommonAPI from "../../../Server/API/CommonAPI";
import LogAggregationService from "../../../Server/Services/LogAggregationService";
import TraceAggregationService from "../../../Server/Services/TraceAggregationService";
import ExceptionAggregationService from "../../../Server/Services/ExceptionAggregationService";
import MetricAggregationService from "../../../Server/Services/MetricAggregationService";
import ResourceFacetResolver, {
  ResourceFacetEntity,
  ResourceFacetListSpec,
} from "../../../Server/Utils/Telemetry/ResourceFacetResolver";
import ResourceEntityFilter, {
  ResourceEntityScope,
} from "../../../Server/Utils/Telemetry/ResourceEntityFilter";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import QueryTimeoutException from "../../../Types/Exception/QueryTimeoutException";
import { RESOURCE_FACET_CATALOG_KEYS } from "../../../Types/Telemetry/ResourceFacetCatalog";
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
 * The four facet endpoints behind the Logs / Traces / Exceptions / Metrics
 * filter sidebars, driven through their real middleware chain.
 *
 * What is pinned here is the LIST-FIRST contract: resource facets fetch
 * their Postgres rows before counting, and a resource type the project has
 * none of answers [] without its ClickHouse count query ever running. The
 * explorers ask for every resource type in the catalog on each refresh, so
 * a regression here multiplies ClickHouse load rather than failing loudly.
 * The response shape (one entry per requested key, resource facets carrying
 * displayName) and per-facet degradation are pinned alongside.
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

const LOGS_ROUTE: string = "/telemetry/logs/facets";
const TRACES_ROUTE: string = "/telemetry/traces/facets";
const EXCEPTIONS_ROUTE: string = "/telemetry/exceptions/facets";
const METRICS_ROUTE: string = "/telemetry/metrics/facets";

type FacetsBody = Record<
  string,
  Array<{ value: string; count: number; displayName?: string }>
>;

type CallResult = {
  thrownToNext: unknown;
  reachedHandler: boolean;
  facets: FacetsBody | undefined;
  // The facets the endpoint could not count in time (issue #4707).
  timedOutFacets: Array<string> | undefined;
};

// What a facet count stopped at the query time limit rejects with.
function stoppedAtLimit(): QueryTimeoutException {
  return new QueryTimeoutException(
    "This query took longer than 45 seconds and was stopped before it finished. Try a shorter time range or more specific filters.",
  );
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

/*
 * Runs a recorded route's middleware chain from requireUserAuthentication
 * on (index 0, getUserMiddleware, only populates the session fields these
 * fixtures set directly).
 */
async function callRoute(data: {
  uri: string;
  request: JSONObject;
  body: JSONObject;
}): Promise<CallResult> {
  const route: RecordedRoute = findRoute(data.uri);

  const req: ExpressRequest = {
    ...data.request,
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

  const outcome: { thrownToNext: unknown; reachedHandler: boolean } = {
    thrownToNext: undefined,
    reachedHandler: false,
  };

  for (let index: number = 1; index < route.handlers.length; index++) {
    const handler: RouterFunction | undefined = route.handlers[index];

    if (!handler) {
      break;
    }

    if (index === route.handlers.length - 1) {
      outcome.reachedHandler = true;
    }

    const step: { calledNext: boolean } = { calledNext: false };

    const next: NextFunction = ((error?: unknown): void => {
      step.calledNext = true;

      if (error) {
        outcome.thrownToNext = error;
      }
    }) as unknown as NextFunction;

    await handler(req, res, next);

    if (!step.calledNext) {
      break;
    }
  }

  const sendJsonObjectResponse: jest.Mock =
    Response.sendJsonObjectResponse as unknown as jest.Mock;
  const jsonCall: Array<unknown> | undefined = sendJsonObjectResponse.mock
    .calls[0] as Array<unknown> | undefined;
  const jsonBody: JSONObject | undefined = jsonCall
    ? (jsonCall[2] as JSONObject)
    : undefined;

  return {
    thrownToNext: outcome.thrownToNext,
    reachedHandler: outcome.reachedHandler,
    facets: jsonBody
      ? (jsonBody["facets"] as unknown as FacetsBody)
      : undefined,
    timedOutFacets: jsonBody
      ? (jsonBody["timedOutFacets"] as unknown as Array<string>)
      : undefined,
  };
}

interface Spy {
  mock: { calls: Array<Array<unknown>> };
  mockImplementation: (implementation: (...args: Array<any>) => any) => unknown;
  mockClear: () => unknown;
}

function spyOn<K extends string, T extends Record<K, unknown>>(
  target: T,
  method: K,
): Spy {
  return jest.spyOn(target as never, method as never) as unknown as Spy;
}

describe("telemetry facet endpoints (list first)", () => {
  let projectId: ObjectID;
  let userId: ObjectID;
  let listedRows: Record<string, Array<ResourceFacetEntity>>;
  let listEntities: Spy;
  let viewerRequest: JSONObject;

  beforeAll(() => {
    recordedRoutes.length = 0;
    /*
     * Loaded lazily: TelemetryAPI calls Express.getRouter() at module scope,
     * so a static import would run the mock factory before `telemetryRouter`
     * is initialised.
     */
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    require("../../../Server/API/TelemetryAPI");
  });

  beforeEach(() => {
    jest.clearAllMocks();

    projectId = ObjectID.generate();
    userId = ObjectID.generate();
    listedRows = {};

    listEntities = spyOn(ResourceFacetResolver, "listEntities");
    listEntities.mockImplementation(
      async (
        _projectId: ObjectID,
        specs: Array<ResourceFacetListSpec>,
      ): Promise<Record<string, Array<ResourceFacetEntity>>> => {
        return Object.fromEntries(
          specs.map(
            (
              spec: ResourceFacetListSpec,
            ): [string, Array<ResourceFacetEntity>] => {
              return [spec.facetKey, listedRows[spec.facetKey] || []];
            },
          ),
        );
      },
    );

    const permissionMap: Dictionary<UserTenantAccessPermission> = {};
    permissionMap[projectId.toString()] = {
      _type: "UserTenantAccessPermission",
      projectId: projectId,
      permissions: [Permission.ProjectMember, Permission.TelemetryViewer].map(
        (permission: Permission): UserPermission => {
          return {
            _type: "UserPermission",
            permission: permission,
            labelIds: [],
            isBlockPermission: false,
          };
        },
      ),
    };

    const databaseProps: DatabaseCommonInteractionProps = {
      tenantId: projectId,
      userId: userId,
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
      userAuthorization: { userId: userId },
    } as unknown as JSONObject;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function listedFacetKeys(): Array<string> {
    const call: Array<unknown> | undefined = listEntities.mock.calls[0];
    const specs: Array<ResourceFacetListSpec> = (
      call ? call[1] : []
    ) as Array<ResourceFacetListSpec>;

    return specs.map((spec: ResourceFacetListSpec): string => {
      return spec.facetKey;
    });
  }

  /*
   * Stubs a per-facet getFacetValues and records the keys it was asked to
   * count. Keys listed in `failing` reject; keys in `stopped` reject the way
   * a count stopped at the query time limit does.
   */
  function stubPerFacetCounts(
    service: { getFacetValues: unknown },
    values: Record<string, Array<{ value: string; count: number }>>,
    failing: Array<string> = [],
    stopped: Array<string> = [],
  ): { counted: Array<string>; requests: Array<JSONObject> } {
    const recorded: { counted: Array<string>; requests: Array<JSONObject> } = {
      counted: [],
      requests: [],
    };

    spyOn(service, "getFacetValues").mockImplementation(
      async (
        request: JSONObject,
      ): Promise<Array<{ value: string; count: number }>> => {
        const facetKey: string = request["facetKey"] as string;
        recorded.counted.push(facetKey);
        recorded.requests.push(request);

        if (failing.includes(facetKey)) {
          throw new Error(`ClickHouse timeout for ${facetKey}`);
        }

        if (stopped.includes(facetKey)) {
          throw stoppedAtLimit();
        }

        return values[facetKey] || [];
      },
    );

    return recorded;
  }

  /*
   * Stubs the one read the listed resource facets share (Exceptions #12274,
   * Logs #12698) and records each call's request. `outcome` "stopped"
   * rejects the way a read stopped at the time limit does, "failed" as any
   * other failure.
   */
  function stubSharedResourceCounts(
    service: { getResourceFacetValues: unknown },
    values: Record<string, Array<{ value: string; count: number }>>,
    outcome?: "stopped" | "failed" | undefined,
  ): Array<JSONObject> {
    const requests: Array<JSONObject> = [];

    spyOn(service, "getResourceFacetValues").mockImplementation(
      async (
        request: JSONObject,
      ): Promise<Record<string, Array<{ value: string; count: number }>>> => {
        requests.push(request);

        if (outcome === "stopped") {
          throw stoppedAtLimit();
        }

        if (outcome === "failed") {
          throw new Error("ClickHouse went away");
        }

        return Object.fromEntries(
          (request["facetKeys"] as Array<string>).map(
            (
              facetKey: string,
            ): [string, Array<{ value: string; count: number }>] => {
              return [facetKey, values[facetKey] || []];
            },
          ),
        );
      },
    );

    return requests;
  }

  describe("POST /telemetry/logs/facets", () => {
    test("counts only the resource types that have rows; the rest answer [] with no ClickHouse query", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        kubernetesClusterId: [
          { id: "k8s-1", displayName: "prod-eu" },
          { id: "k8s-2", displayName: "prod-us" },
        ],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        LogAggregationService,
        { severityText: [{ value: "Error", count: 4 }] },
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        LogAggregationService,
        {
          primaryEntityId: [{ value: "svc-1", count: 40 }],
          kubernetesClusterId: [{ value: "k8s-2", count: 9 }],
        },
      );

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "severityText",
            "primaryEntityId",
            ...RESOURCE_FACET_CATALOG_KEYS,
          ],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      // The plain facet has a read; the two listed resource facets share one.
      expect(counts.counted).toEqual(["severityText"]);
      expect(
        shared.map((request: JSONObject): unknown => {
          return request["facetKeys"];
        }),
      ).toEqual([["primaryEntityId", "kubernetesClusterId"]]);

      expect(Object.keys(result.facets!).sort()).toEqual(
        ["severityText", "primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS]
          .slice()
          .sort(),
      );
      expect(result.facets!["severityText"]).toEqual([
        { value: "Error", count: 4 },
      ]);
      expect(result.facets!["primaryEntityId"]).toEqual([
        { value: "svc-1", count: 40, displayName: "checkout" },
      ]);
      expect(result.facets!["kubernetesClusterId"]).toEqual([
        { value: "k8s-2", count: 9, displayName: "prod-us" },
        { value: "k8s-1", count: 0, displayName: "prod-eu" },
      ]);
      for (const facetKey of RESOURCE_FACET_CATALOG_KEYS) {
        if (facetKey !== "kubernetesClusterId") {
          expect(result.facets![facetKey]).toEqual([]);
        }
      }
    });

    test("lists every requested resource facet in one batch, with its search text and the limit", async () => {
      stubPerFacetCounts(LogAggregationService, {});

      await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["severityText", "hostId", "iotFleetId"],
          facetSearchText: { hostId: "web", severityText: "ignored" },
          limit: 200,
        },
      });

      expect(listEntities.mock.calls).toHaveLength(1);
      // A project-wide reader lists every resource: nothing narrowed, nothing taken away.
      expect(listEntities.mock.calls[0]![1]).toEqual([
        {
          facetKey: "hostId",
          searchText: "web",
          limit: 200,
          scope: { readableIds: null, blockedIds: [] },
        },
        {
          facetKey: "iotFleetId",
          searchText: undefined,
          limit: 200,
          scope: { readableIds: null, blockedIds: [] },
        },
      ]);
    });

    test("keeps the two-key default when the body names no facets", async () => {
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        LogAggregationService,
        {},
      );

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {},
      });

      expect(Object.keys(result.facets!).sort()).toEqual([
        "primaryEntityId",
        "severityText",
      ]);
      expect(listedFacetKeys()).toEqual(["primaryEntityId"]);
      expect(counts.counted).toEqual(["severityText"]);
    });

    test("a failing count degrades per facet: plain facets to [], resource facets to their rows at count 0", async () => {
      listedRows = { hostId: [{ id: "h1", displayName: "web-1" }] };
      stubPerFacetCounts(LogAggregationService, {}, ["severityText", "hostId"]);

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["severityText", "hostId"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        severityText: [],
        hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
      });
    });

    /*
     * A count the time limit stopped used to look exactly like a facet with
     * nothing in it, or a resource list with every count at 0 (issue
     * #4707). It still degrades the same way — the sidebar keeps the rest —
     * and the response now names it, so the sidebar can say so.
     */
    test("a count stopped at the time limit is named in timedOutFacets; the rest still answer", async () => {
      listedRows = { hostId: [{ id: "h1", displayName: "web-1" }] };
      stubPerFacetCounts(
        LogAggregationService,
        { primaryEntityId: [] },
        ["primaryEntityId"],
        ["severityText", "hostId"],
      );

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["severityText", "hostId", "primaryEntityId"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        severityText: [],
        hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
        primaryEntityId: [],
      });
      // A failure that is not the time limit is not called one.
      expect([...(result.timedOutFacets || [])].sort()).toEqual([
        "hostId",
        "severityText",
      ]);
    });

    test("a request that counted everything in time names no facet", async () => {
      stubPerFacetCounts(LogAggregationService, {
        severityText: [{ value: "Error", count: 4 }],
      });

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["severityText"] },
      });

      expect(result.timedOutFacets).toEqual([]);
    });

    test("a selection on a newly filterable type reaches the count queries as a resource scope", async () => {
      const fleetId: string = ObjectID.generate().toString();
      const fleetScope: ResourceEntityScope = {
        entityIds: [fleetId],
        entityKeys: [],
        attributeKey: "resource.iot.fleet.name",
        attributeValues: ["sensors"],
      };
      const resolveScopes: Spy = spyOn(ResourceEntityFilter, "resolveScopes");
      resolveScopes.mockImplementation(
        async (): Promise<Array<ResourceEntityScope>> => {
          return [fleetScope];
        },
      );
      const counts: { requests: Array<JSONObject> } = stubPerFacetCounts(
        LogAggregationService,
        {},
      );

      await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["severityText"],
          resourceFilters: { iotFleetId: [fleetId] },
        },
      });

      expect(resolveScopes.mock.calls[0]![0]).toEqual({
        projectId,
        selections: { iotFleetId: [fleetId] },
      });
      expect(counts.requests[0]!["resourceScopes"]).toEqual([fleetScope]);
    });

    test("Services and three resource types with logs are counted by ONE read, merged into each facet (#12698)", async () => {
      listedRows = {
        primaryEntityId: [
          { id: "svc-1", displayName: "checkout" },
          { id: "svc-2", displayName: "billing" },
        ],
        hostId: [{ id: "host-1", displayName: "web-01" }],
        dockerHostId: [{ id: "dh-1", displayName: "build-box" }],
        kubernetesClusterId: [{ id: "k8s-1", displayName: "prod" }],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        LogAggregationService,
        { severityText: [{ value: "Error", count: 12 }] },
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        LogAggregationService,
        {
          primaryEntityId: [
            { value: "svc-2", count: 4000 },
            { value: "svc-1", count: 900 },
          ],
          hostId: [{ value: "host-1", count: 50 }],
          kubernetesClusterId: [{ value: "k8s-1", count: 7 }],
        },
      );

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "severityText",
            "primaryEntityId",
            ...RESOURCE_FACET_CATALOG_KEYS,
          ],
        },
      });

      expect(shared).toHaveLength(1);
      // The facets that listed rows, in the catalog's order.
      expect(shared[0]!["facetKeys"]).toEqual([
        "primaryEntityId",
        "hostId",
        "dockerHostId",
        "kubernetesClusterId",
      ]);
      expect(counts.counted).toEqual(["severityText"]);
      expect(result.facets!["primaryEntityId"]).toEqual([
        { value: "svc-2", count: 4000, displayName: "billing" },
        { value: "svc-1", count: 900, displayName: "checkout" },
      ]);
      expect(result.facets!["hostId"]).toEqual([
        { value: "host-1", count: 50, displayName: "web-01" },
      ]);
      // Listed, and no lines in the window.
      expect(result.facets!["dockerHostId"]).toEqual([
        { value: "dh-1", count: 0, displayName: "build-box" },
      ]);
      expect(result.facets!["kubernetesClusterId"]).toEqual([
        { value: "k8s-1", count: 7, displayName: "prod" },
      ]);
      expect(result.facets!["severityText"]).toEqual([
        { value: "Error", count: 12 },
      ]);
      expect(result.timedOutFacets).toEqual([]);
    });

    test("Services alone is counted by its own read: the shared read never runs (#12698)", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        LogAggregationService,
        { primaryEntityId: [{ value: "svc-1", count: 31 }] },
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        LogAggregationService,
        {},
      );

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "severityText",
            "primaryEntityId",
            ...RESOURCE_FACET_CATALOG_KEYS,
          ],
        },
      });

      expect(shared).toEqual([]);
      expect(counts.counted.sort()).toEqual([
        "primaryEntityId",
        "severityText",
      ]);
      expect(result.facets!["primaryEntityId"]).toEqual([
        { value: "svc-1", count: 31, displayName: "checkout" },
      ]);
    });

    test("the shared read gets the window, the caller's scope and every filter a facet's own read gets", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        hostId: [{ id: "host-1", displayName: "web-01" }],
      };
      const counts: { requests: Array<JSONObject> } = stubPerFacetCounts(
        LogAggregationService,
        {},
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        LogAggregationService,
        {},
      );
      const billing: string = ObjectID.generate().toString();
      const checkout: string = ObjectID.generate().toString();

      await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["primaryEntityId", "hostId", "severityText"],
          startTime: "2026-09-01T00:00:00.000Z",
          endTime: "2026-09-01T06:00:00.000Z",
          limit: 40,
          serviceIds: [checkout],
          excludedServiceIds: [billing],
          entityKeys: ["k8s:cluster:prod"],
          severityTexts: ["Error"],
          excludedSeverityTexts: ["Debug"],
          bodySearchText: "timed out",
          traceIds: ["4bf92f3577b34da6a3ce929d0e0e4736"],
          spanIds: ["00f067aa0ba902b7"],
          sessionIds: ["session-1"],
          attributes: { "http.method": "GET" },
        },
      });

      expect(shared).toHaveLength(1);
      expect(counts.requests).toHaveLength(1);

      const { facetKeys, ...sharedRequest } = shared[0]!;
      const { facetKey, ...ownRequest } = counts.requests[0]!;

      expect(facetKeys).toEqual(["primaryEntityId", "hostId"]);
      expect(facetKey).toBe("severityText");
      expect(sharedRequest).toEqual(ownRequest);
      expect(sharedRequest["limit"]).toBe(40);
      expect(sharedRequest["bodySearchText"]).toBe("timed out");
      expect(sharedRequest["attributes"]).toEqual({ "http.method": "GET" });
      expect(String(sharedRequest["serviceIds"])).toBe(checkout);
      expect(String(sharedRequest["excludedServiceIds"])).toBe(billing);
      expect((sharedRequest["startTime"] as Date).toISOString()).toBe(
        "2026-09-01T00:00:00.000Z",
      );
    });

    test("a shared read stopped at the time limit names every facet it counts, and each keeps its rows", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        hostId: [{ id: "host-1", displayName: "web-01" }],
      };
      stubPerFacetCounts(LogAggregationService, {
        severityText: [{ value: "Error", count: 1 }],
      });
      const requests: Array<JSONObject> = stubSharedResourceCounts(
        LogAggregationService,
        {},
        "stopped",
      );

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "primaryEntityId",
            "hostId",
            "kubernetesClusterId",
            "severityText",
          ],
        },
      });

      expect(requests).toHaveLength(1);
      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        primaryEntityId: [
          { value: "svc-1", count: 0, displayName: "checkout" },
        ],
        hostId: [{ value: "host-1", count: 0, displayName: "web-01" }],
        kubernetesClusterId: [],
        severityText: [{ value: "Error", count: 1 }],
      });
      expect(result.timedOutFacets).toEqual(["primaryEntityId", "hostId"]);
    });

    test("a shared read that fails otherwise names no facet", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        hostId: [{ id: "host-1", displayName: "web-01" }],
      };
      stubPerFacetCounts(LogAggregationService, {});
      stubSharedResourceCounts(LogAggregationService, {}, "failed");

      const result: CallResult = await callRoute({
        uri: LOGS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["primaryEntityId", "hostId"] },
      });

      expect(result.facets).toEqual({
        primaryEntityId: [
          { value: "svc-1", count: 0, displayName: "checkout" },
        ],
        hostId: [{ value: "host-1", count: 0, displayName: "web-01" }],
      });
      expect(result.timedOutFacets).toEqual([]);
    });
  });

  describe("POST /telemetry/exceptions/facets", () => {
    test("the default facet list covers every catalog resource type, and only listed ones are counted", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        serverlessFunctionId: [{ id: "fn-1", displayName: "resize-image" }],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        ExceptionAggregationService,
        { exceptionType: [{ value: "TypeError", count: 3 }] },
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        ExceptionAggregationService,
        {
          serverlessFunctionId: [{ value: "fn-1", count: 3 }],
        },
      );

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: {},
      });

      expect(listedFacetKeys()).toEqual([
        "primaryEntityId",
        ...RESOURCE_FACET_CATALOG_KEYS,
      ]);
      expect(Object.keys(result.facets!)).toEqual([
        "primaryEntityId",
        ...RESOURCE_FACET_CATALOG_KEYS,
        "exceptionType",
        "environment",
      ]);
      // The plain facets each have a read; the listed resource facets share one.
      expect(counts.counted.sort()).toEqual(["environment", "exceptionType"]);
      expect(
        shared.map((request: JSONObject): unknown => {
          return request["facetKeys"];
        }),
      ).toEqual([["primaryEntityId", "serverlessFunctionId"]]);
      expect(result.facets!["serverlessFunctionId"]).toEqual([
        { value: "fn-1", count: 3, displayName: "resize-image" },
      ]);
      expect(result.facets!["primaryEntityId"]).toEqual([
        { value: "svc-1", count: 0, displayName: "checkout" },
      ]);
      expect(result.facets!["dockerSwarmClusterId"]).toEqual([]);
      expect(result.timedOutFacets).toEqual([]);
    });

    test("Services and three resource types with exceptions are counted by ONE read, merged into each facet (#12274)", async () => {
      listedRows = {
        primaryEntityId: [
          { id: "svc-1", displayName: "checkout" },
          { id: "svc-2", displayName: "billing" },
        ],
        hostId: [{ id: "host-1", displayName: "web-01" }],
        rumApplicationId: [{ id: "rum-1", displayName: "storefront" }],
        kubernetesClusterId: [{ id: "k8s-1", displayName: "prod" }],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        ExceptionAggregationService,
        {},
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        ExceptionAggregationService,
        {
          primaryEntityId: [
            { value: "svc-2", count: 40 },
            { value: "svc-1", count: 9 },
          ],
          hostId: [{ value: "host-1", count: 5 }],
          rumApplicationId: [{ value: "rum-1", count: 17 }],
          kubernetesClusterId: [{ value: "k8s-1", count: 2 }],
        },
      );

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "primaryEntityId",
            ...RESOURCE_FACET_CATALOG_KEYS,
            "exceptionType",
          ],
        },
      });

      expect(shared).toHaveLength(1);
      expect(shared[0]!["facetKeys"]).toEqual([
        "primaryEntityId",
        "hostId",
        "kubernetesClusterId",
        "rumApplicationId",
      ]);
      expect(counts.counted).toEqual(["exceptionType"]);
      expect(result.facets!["primaryEntityId"]).toEqual([
        { value: "svc-2", count: 40, displayName: "billing" },
        { value: "svc-1", count: 9, displayName: "checkout" },
      ]);
      expect(result.facets!["hostId"]).toEqual([
        { value: "host-1", count: 5, displayName: "web-01" },
      ]);
      expect(result.facets!["rumApplicationId"]).toEqual([
        { value: "rum-1", count: 17, displayName: "storefront" },
      ]);
      expect(result.facets!["kubernetesClusterId"]).toEqual([
        { value: "k8s-1", count: 2, displayName: "prod" },
      ]);
    });

    test("one resource facet that listed rows is counted by its own read: the shared read never runs (#12698)", async () => {
      listedRows = {
        rumApplicationId: [{ id: "rum-1", displayName: "storefront" }],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        ExceptionAggregationService,
        { rumApplicationId: [{ value: "rum-1", count: 6 }] },
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        ExceptionAggregationService,
        {},
      );

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: {},
      });

      expect(shared).toEqual([]);
      expect(counts.counted.sort()).toEqual([
        "environment",
        "exceptionType",
        "rumApplicationId",
      ]);
      expect(result.facets!["rumApplicationId"]).toEqual([
        { value: "rum-1", count: 6, displayName: "storefront" },
      ]);
    });

    test("no resource facet listed rows: the shared read never runs", async () => {
      stubPerFacetCounts(ExceptionAggregationService, {});
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        ExceptionAggregationService,
        {},
      );

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: {},
      });

      expect(shared).toEqual([]);
      for (const facetKey of [
        "primaryEntityId",
        ...RESOURCE_FACET_CATALOG_KEYS,
      ]) {
        expect(result.facets![facetKey]).toEqual([]);
      }
    });

    test("the shared read gets the window, the caller's scope and every filter a facet's own read gets", async () => {
      listedRows = {
        hostId: [{ id: "host-1", displayName: "web-01" }],
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
      };
      const counts: { requests: Array<JSONObject> } = stubPerFacetCounts(
        ExceptionAggregationService,
        {},
      );
      const shared: Array<JSONObject> = stubSharedResourceCounts(
        ExceptionAggregationService,
        {},
      );
      const billing: string = ObjectID.generate().toString();
      const checkout: string = ObjectID.generate().toString();

      await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["hostId", "primaryEntityId", "environment"],
          startTime: "2026-09-01T00:00:00.000Z",
          endTime: "2026-09-01T06:00:00.000Z",
          limit: 40,
          serviceIds: [checkout],
          excludedServiceIds: [billing],
          exceptionTypes: ["TypeError"],
          environments: ["production"],
          excludedExceptionTypes: ["ANR"],
          excludedEnvironments: ["staging"],
          fingerprints: ["f1"],
          traceIds: ["4bf92f3577b34da6a3ce929d0e0e4736"],
          escaped: true,
          messageSearchText: "timed out",
        },
      });

      expect(shared).toHaveLength(1);
      expect(counts.requests).toHaveLength(1);

      const { facetKeys, ...sharedRequest } = shared[0]!;
      const { facetKey, ...ownRequest } = counts.requests[0]!;

      expect(facetKeys).toEqual(["hostId", "primaryEntityId"]);
      expect(facetKey).toBe("environment");
      expect(sharedRequest).toEqual(ownRequest);
      expect(sharedRequest["limit"]).toBe(40);
      expect(sharedRequest["messageSearchText"]).toBe("timed out");
      expect(String(sharedRequest["serviceIds"])).toBe(checkout);
      expect(String(sharedRequest["excludedServiceIds"])).toBe(billing);
    });
  });

  describe("timedOutFacets on the exception and metric facets", () => {
    function stubSharedResourceRead(
      outcome: "stopped" | "failed",
    ): Array<JSONObject> {
      return stubSharedResourceCounts(ExceptionAggregationService, {}, outcome);
    }

    test("POST /telemetry/exceptions/facets: a shared resource read stopped at the time limit names every facet it counts, and no facet that listed nothing", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        hostId: [{ id: "host-1", displayName: "web-01" }],
      };
      stubPerFacetCounts(ExceptionAggregationService, {
        environment: [{ value: "prod", count: 1 }],
      });
      const requests: Array<JSONObject> = stubSharedResourceRead("stopped");

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "primaryEntityId",
            "hostId",
            "kubernetesClusterId",
            "environment",
          ],
        },
      });

      expect(requests).toHaveLength(1);
      expect(result.thrownToNext).toBeUndefined();
      // Each listed facet still lists its rows, uncounted.
      expect(result.facets).toEqual({
        primaryEntityId: [
          { value: "svc-1", count: 0, displayName: "checkout" },
        ],
        hostId: [{ value: "host-1", count: 0, displayName: "web-01" }],
        kubernetesClusterId: [],
        environment: [{ value: "prod", count: 1 }],
      });
      expect(result.timedOutFacets).toEqual(["primaryEntityId", "hostId"]);
    });

    test("POST /telemetry/exceptions/facets: a shared resource read that fails otherwise names no facet", async () => {
      listedRows = {
        hostId: [{ id: "host-1", displayName: "web-01" }],
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
      };
      stubPerFacetCounts(ExceptionAggregationService, {});
      const requests: Array<JSONObject> = stubSharedResourceRead("failed");

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["hostId", "primaryEntityId"] },
      });

      expect(requests).toHaveLength(1);
      expect(result.facets).toEqual({
        hostId: [{ value: "host-1", count: 0, displayName: "web-01" }],
        primaryEntityId: [
          { value: "svc-1", count: 0, displayName: "checkout" },
        ],
      });
      expect(result.timedOutFacets).toEqual([]);
    });

    test("POST /telemetry/exceptions/facets names a count stopped at the time limit", async () => {
      stubPerFacetCounts(
        ExceptionAggregationService,
        { environment: [{ value: "prod", count: 1 }] },
        [],
        ["exceptionType"],
      );

      const result: CallResult = await callRoute({
        uri: EXCEPTIONS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["exceptionType", "environment"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        exceptionType: [],
        environment: [{ value: "prod", count: 1 }],
      });
      expect(result.timedOutFacets).toEqual(["exceptionType"]);
    });

    test("POST /telemetry/metrics/facets names a count stopped at the time limit", async () => {
      listedRows = { primaryEntityId: [{ id: "svc-1", displayName: "api" }] };
      stubPerFacetCounts(MetricAggregationService, {}, [], ["primaryEntityId"]);

      const result: CallResult = await callRoute({
        uri: METRICS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["primaryEntityId"] },
      });

      expect(result.facets).toEqual({
        primaryEntityId: [{ value: "svc-1", count: 0, displayName: "api" }],
      });
      expect(result.timedOutFacets).toEqual(["primaryEntityId"]);
    });
  });

  describe("POST /telemetry/metrics/facets", () => {
    test("the default facet list is Services plus every catalog type; nothing listed means no count query at all", async () => {
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        MetricAggregationService,
        { primaryEntityId: [{ value: "svc-1", count: 1 }] },
      );

      const result: CallResult = await callRoute({
        uri: METRICS_ROUTE,
        request: viewerRequest,
        body: {},
      });

      expect(listedFacetKeys()).toEqual([
        "primaryEntityId",
        ...RESOURCE_FACET_CATALOG_KEYS,
      ]);
      expect(counts.counted).toEqual([]);
      expect(result.facets).toEqual(
        Object.fromEntries(
          ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS].map(
            (facetKey: string): [string, Array<never>] => {
              return [facetKey, []];
            },
          ),
        ),
      );
    });

    test("a type with rows is counted and merged", async () => {
      listedRows = { vmwareVCenterId: [{ id: "vc-1", displayName: "vc-eu" }] };
      stubPerFacetCounts(MetricAggregationService, {
        vmwareVCenterId: [{ value: "vc-1", count: 12 }],
      });

      const result: CallResult = await callRoute({
        uri: METRICS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["vmwareVCenterId", "proxmoxClusterId"] },
      });

      expect(result.facets).toEqual({
        vmwareVCenterId: [{ value: "vc-1", count: 12, displayName: "vc-eu" }],
        proxmoxClusterId: [],
      });
    });

    test("a storage array with rows is counted and merged under its own facet key", async () => {
      listedRows = {
        storageArrayId: [{ id: "sa-1", displayName: "pure-prod-01" }],
      };
      const counts: { counted: Array<string> } = stubPerFacetCounts(
        MetricAggregationService,
        { storageArrayId: [{ value: "sa-1", count: 7 }] },
      );

      const result: CallResult = await callRoute({
        uri: METRICS_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["storageArrayId", "cephClusterId"] },
      });

      expect(listedFacetKeys()).toEqual(["storageArrayId", "cephClusterId"]);
      // The Ceph facet listed no rows, so only the storage array is counted.
      expect(counts.counted).toEqual(["storageArrayId"]);
      expect(result.facets).toEqual({
        storageArrayId: [
          { value: "sa-1", count: 7, displayName: "pure-prod-01" },
        ],
        cephClusterId: [],
      });
    });
  });

  describe("POST /telemetry/traces/facets", () => {
    interface TraceSpies {
      sample: Spy;
      resourceCounts: Spy;
      rootSpan: Spy;
      entrySpan: Spy;
      hasException: Spy;
    }

    function stubTraceCounts(data: {
      serviceCounts?: Array<[string, number]>;
      statusCounts?: Array<[string, number]>;
      failResourceCounts?: boolean;
      // Which count sources the time limit stops (issue #4707).
      stop?: Array<
        "sample" | "resourceCounts" | "rootSpan" | "entrySpan" | "hasException"
      >;
    }): TraceSpies {
      const stops: (
        source:
          | "sample"
          | "resourceCounts"
          | "rootSpan"
          | "entrySpan"
          | "hasException",
      ) => void = (
        source:
          | "sample"
          | "resourceCounts"
          | "rootSpan"
          | "entrySpan"
          | "hasException",
      ): void => {
        if ((data.stop || []).includes(source)) {
          throw stoppedAtLimit();
        }
      };

      const sample: Spy = spyOn(
        TraceAggregationService,
        "getFacetValuesFromSample",
      );
      sample.mockImplementation(
        async (request: JSONObject): Promise<JSONObject> => {
          stops("sample");

          return Object.fromEntries(
            (request["facetKeys"] as Array<string>).map(
              (facetKey: string): [string, Array<JSONObject>] => {
                return [facetKey, [{ value: `${facetKey}-v`, count: 1 }]];
              },
            ),
          );
        },
      );

      const resourceCounts: Spy = spyOn(
        TraceAggregationService,
        "getResourceFacetCounts",
      );
      resourceCounts.mockImplementation(
        async (): Promise<{
          serviceCounts: Map<string, number>;
          statusCounts: Map<string, number>;
        }> => {
          if (data.failResourceCounts) {
            throw new Error("projection query timed out");
          }

          stops("resourceCounts");

          return {
            serviceCounts: new Map<string, number>(data.serviceCounts || []),
            statusCounts: new Map<string, number>(data.statusCounts || []),
          };
        },
      );

      const rootSpan: Spy = spyOn(TraceAggregationService, "getRootSpanCounts");
      rootSpan.mockImplementation(
        async (): Promise<{ rootCount: number; nonRootCount: number }> => {
          stops("rootSpan");

          return { rootCount: 2, nonRootCount: 5 };
        },
      );

      const entrySpan: Spy = spyOn(
        TraceAggregationService,
        "getEntrySpanCounts",
      );
      entrySpan.mockImplementation(
        async (): Promise<{ entryCount: number; nonEntryCount: number }> => {
          stops("entrySpan");

          return { entryCount: 3, nonEntryCount: 4 };
        },
      );

      const hasException: Spy = spyOn(
        TraceAggregationService,
        "getHasExceptionCounts",
      );
      hasException.mockImplementation(
        async (): Promise<{
          withExceptionCount: number;
          withoutExceptionCount: number;
        }> => {
          stops("hasException");

          return { withExceptionCount: 1, withoutExceptionCount: 6 };
        },
      );

      return { sample, resourceCounts, rootSpan, entrySpan, hasException };
    }

    test("skips the shared resource count query when no statusCode is requested and no resource type has rows", async () => {
      const spies: TraceSpies = stubTraceCounts({});

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["kind", "isRootSpan", ...RESOURCE_FACET_CATALOG_KEYS],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(spies.resourceCounts.mock.calls).toHaveLength(0);
      expect(listedFacetKeys()).toEqual([...RESOURCE_FACET_CATALOG_KEYS]);

      // Resource keys never go to the sample.
      expect(
        (spies.sample.mock.calls[0]![0] as JSONObject)["facetKeys"],
      ).toEqual(["kind"]);

      expect(result.facets!["kind"]).toEqual([{ value: "kind-v", count: 1 }]);
      expect(result.facets!["isRootSpan"]).toEqual([
        { value: "true", count: 2 },
        { value: "false", count: 5 },
      ]);
      for (const facetKey of RESOURCE_FACET_CATALOG_KEYS) {
        expect(result.facets![facetKey]).toEqual([]);
      }
    });

    test("still runs the shared count query for statusCode even when no resource type has rows", async () => {
      const spies: TraceSpies = stubTraceCounts({
        statusCounts: [
          ["0", 3],
          ["2", 8],
        ],
      });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["statusCode", "hostId"] },
      });

      expect(spies.resourceCounts.mock.calls).toHaveLength(1);
      expect(result.facets!["statusCode"]).toEqual([
        { value: "2", count: 8 },
        { value: "0", count: 3 },
      ]);
      expect(result.facets!["hostId"]).toEqual([]);
    });

    test("runs the shared count query once as soon as any resource type has rows, and merges it into each", async () => {
      listedRows = {
        primaryEntityId: [{ id: "svc-1", displayName: "checkout" }],
        iotFleetId: [{ id: "fleet-1", displayName: "sensors" }],
      };
      const spies: TraceSpies = stubTraceCounts({
        serviceCounts: [
          ["svc-1", 30],
          ["fleet-1", 2],
        ],
      });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["primaryEntityId", "iotFleetId", "cephClusterId"],
        },
      });

      expect(spies.resourceCounts.mock.calls).toHaveLength(1);
      expect(spies.sample.mock.calls).toHaveLength(0);
      expect(result.facets).toEqual({
        primaryEntityId: [
          { value: "svc-1", count: 30, displayName: "checkout" },
        ],
        iotFleetId: [{ value: "fleet-1", count: 2, displayName: "sensors" }],
        cephClusterId: [],
      });
    });

    test("a failing count query keeps listed rows at count 0", async () => {
      listedRows = { hostId: [{ id: "h1", displayName: "web-1" }] };
      stubTraceCounts({ failResourceCounts: true });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["hostId", "statusCode"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
        statusCode: [],
      });
    });

    test("a failing count that is not the time limit names no facet", async () => {
      listedRows = { hostId: [{ id: "h1", displayName: "web-1" }] };
      stubTraceCounts({ failResourceCounts: true });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["hostId", "statusCode"] },
      });

      expect(result.timedOutFacets).toEqual([]);
    });

    /*
     * The shared resource count serves statusCode and every resource facet
     * that listed rows: when the time limit stops it, each of them is named —
     * a listed host at 0 would otherwise read as "no spans from this host".
     */
    test("the shared resource count stopped at the limit names statusCode and every resource facet it counts", async () => {
      listedRows = { hostId: [{ id: "h1", displayName: "web-1" }] };
      stubTraceCounts({ stop: ["resourceCounts"] });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["hostId", "statusCode", "kind"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
        statusCode: [],
        kind: [{ value: "kind-v", count: 1 }],
      });
      expect([...(result.timedOutFacets || [])].sort()).toEqual([
        "hostId",
        "statusCode",
      ]);
    });

    /*
     * A resource facet that listed nothing answers [] whether the shared
     * count finished or not: the project has none of that resource. Named
     * as stopped, the sidebar would keep an empty type on screen as "Not
     * counted" instead of folding it into "N empty filters hidden".
     */
    test("REGRESSION: a stop does not name a resource facet that listed nothing", async () => {
      listedRows = { hostId: [{ id: "h1", displayName: "web-1" }] };
      stubTraceCounts({ stop: ["resourceCounts"] });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: [
            "hostId",
            "dockerHostId",
            "kubernetesClusterId",
            "statusCode",
          ],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        hostId: [{ value: "h1", count: 0, displayName: "web-1" }],
        dockerHostId: [],
        kubernetesClusterId: [],
        statusCode: [],
      });
      expect([...(result.timedOutFacets || [])].sort()).toEqual([
        "hostId",
        "statusCode",
      ]);
    });

    test("a stop with only statusCode asked for names statusCode alone", async () => {
      stubTraceCounts({ stop: ["resourceCounts"] });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["dockerHostId", "statusCode"] },
      });

      expect(result.timedOutFacets).toEqual(["statusCode"]);
    });

    test("entry spans are counted exactly beside root spans, never sampled, and only when asked for", async () => {
      const spies: TraceSpies = stubTraceCounts({});

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["kind", "isEntrySpan", "isRootSpan"],
          entryOnly: true,
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(
        (spies.sample.mock.calls[0]![0] as JSONObject)["facetKeys"],
      ).toEqual(["kind"]);
      expect(spies.entrySpan.mock.calls).toHaveLength(1);
      // The list's own span type rides along; the count itself ignores it.
      expect(
        (spies.entrySpan.mock.calls[0]![0] as JSONObject)["entryOnly"],
      ).toBe(true);
      expect(result.facets!["isEntrySpan"]).toEqual([
        { value: "true", count: 3 },
        { value: "false", count: 4 },
      ]);
      expect(result.facets!["isRootSpan"]).toEqual([
        { value: "true", count: 2 },
        { value: "false", count: 5 },
      ]);

      // Not asked for: not counted.
      spies.entrySpan.mockClear();
      await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["isRootSpan"] },
      });
      expect(spies.entrySpan.mock.calls).toHaveLength(0);
    });

    test("entry-span counts the time limit stopped are named as isEntrySpan", async () => {
      stubTraceCounts({ stop: ["entrySpan"] });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["isEntrySpan", "isRootSpan"] },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets!["isEntrySpan"]).toEqual([]);
      expect(result.facets!["isRootSpan"]).toEqual([
        { value: "true", count: 2 },
        { value: "false", count: 5 },
      ]);
      expect(result.timedOutFacets).toEqual(["isEntrySpan"]);
    });

    test("the sample, root-span and exception counts each name their own facets", async () => {
      stubTraceCounts({ stop: ["sample", "rootSpan", "hasException"] });

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["kind", "name", "isRootSpan", "hasException"],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.facets).toEqual({
        kind: [],
        name: [],
        isRootSpan: [],
        hasException: [],
      });
      expect([...(result.timedOutFacets || [])].sort()).toEqual([
        "hasException",
        "isRootSpan",
        "kind",
        "name",
      ]);
    });

    test("passes facet search text and limit to the listing", async () => {
      stubTraceCounts({});

      await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: {
          facetKeys: ["dockerSwarmClusterId", "name"],
          facetSearchText: { dockerSwarmClusterId: "swarm" },
          limit: 50,
        },
      });

      expect(listEntities.mock.calls[0]![1]).toEqual([
        {
          facetKey: "dockerSwarmClusterId",
          searchText: "swarm",
          limit: 50,
          scope: { readableIds: null, blockedIds: [] },
        },
      ]);
    });

    test("a request with no resource facets and no statusCode never lists or counts resources", async () => {
      const spies: TraceSpies = stubTraceCounts({});

      const result: CallResult = await callRoute({
        uri: TRACES_ROUTE,
        request: viewerRequest,
        body: { facetKeys: ["kind", "hasException"] },
      });

      expect(listEntities.mock.calls).toHaveLength(0);
      expect(spies.resourceCounts.mock.calls).toHaveLength(0);
      expect(result.facets).toEqual({
        kind: [{ value: "kind-v", count: 1 }],
        hasException: [
          { value: "true", count: 1 },
          { value: "false", count: 6 },
        ],
      });
    });
  });
});
