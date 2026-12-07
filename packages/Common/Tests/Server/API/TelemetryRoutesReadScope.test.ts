import fs from "fs";
import path from "path";
import CommonAPI from "../../../Server/API/CommonAPI";
import LogAggregationService from "../../../Server/Services/LogAggregationService";
import TraceAggregationService from "../../../Server/Services/TraceAggregationService";
import ExceptionAggregationService from "../../../Server/Services/ExceptionAggregationService";
import MetricAggregationService from "../../../Server/Services/MetricAggregationService";
import MetricService from "../../../Server/Services/MetricService";
import ProfileAggregationService from "../../../Server/Services/ProfileAggregationService";
import ProfileService from "../../../Server/Services/ProfileService";
import LogService from "../../../Server/Services/LogService";
import SpanService from "../../../Server/Services/SpanService";
import ExceptionInstanceService from "../../../Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import ProfileSampleService from "../../../Server/Services/ProfileSampleService";
import TelemetryAttributeService from "../../../Server/Services/TelemetryAttributeService";
import LlmConversationService from "../../../Server/Services/LlmConversationService";
import LlmMetricUsageReader from "../../../Server/Utils/Telemetry/LlmMetricUsageReader";
import LlmUsageReader, {
  LlmUsageReadQuery,
} from "../../../Server/Utils/Telemetry/LlmUsageReader";
import { emptyLlmUsageResponse } from "../../../Types/Telemetry/LlmUsageApi";
import Metric from "../../../Models/AnalyticsModels/Metric";
import Profile from "../../../Models/AnalyticsModels/Profile";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import LlmSetupCheckReader, {
  LlmSetupCheckQuery,
} from "../../../Server/Utils/Telemetry/LlmSetupCheckReader";
import {
  LLM_CONVERSATION_DEFAULT_LOOKBACK_MS,
  LLM_CONVERSATION_HINT_PADDING_MS,
  LLM_CONVERSATION_MAX_PAGE_SIZE,
  LlmConversationKeyKind,
  LlmConversationSort,
} from "../../../Types/Telemetry/LlmConversationApi";
import { LlmAnswerIssue } from "../../../Types/Telemetry/LlmAnswerIssue";
import { LLM_MONITOR_DEFAULT_WINDOW_SECONDS } from "../../../Types/Monitor/MonitorStepLlmMonitor";
import BadDataException from "../../../Types/Exception/BadDataException";
import TelemetryReadAccess from "../../../Server/Utils/Telemetry/TelemetryReadAccess";
import TelemetrySourceMapService from "../../../Server/Services/TelemetrySourceMapService";
import TraceHealthService, {
  TraceHealthRequest,
} from "../../../Server/Services/TraceHealthService";
import OwnerTableRegistry from "../../../Server/Types/Database/Permissions/OwnerTableRegistry";
import ResourceFacetResolver, {
  ResourceFacetEntity,
  ResourceFacetListSpec,
} from "../../../Server/Utils/Telemetry/ResourceFacetResolver";
import TelemetryReadScopeUtil, {
  TelemetryReadScope,
  TelemetryServiceFilter,
} from "../../../Server/Utils/Telemetry/TelemetryReadScope";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import Permission, { UserPermission } from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import { MockFunction } from "../../MockType";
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
 * EVERY /telemetry/* READ FOLLOWS THE CALLER'S READ SCOPE.
 *
 * Each route below runs through its real guards and handler; only the
 * ClickHouse reads behind it (the aggregation services) and the Postgres
 * lookups behind the owner table registry are answered here. Four callers
 * read the same project:
 *
 *   - a project-wide reader, who reads every service;
 *   - a reader limited to label A, who reads service A only;
 *   - a reader limited to what they own, who reads service B (which they
 *     own) and the project's unattributed bucket;
 *   - a project-wide reader with a block on label C, who reads every service
 *     but C.
 *
 * For each route the request its aggregation read receives must say exactly
 * that: the services to keep (serviceIds) and the services to leave out
 * (excludedServiceIds).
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

const PROJECT_ID: ObjectID = ObjectID.generate();
const USER_ID: ObjectID = ObjectID.generate();
const TEAM_ID: ObjectID = ObjectID.generate();

// Carries label A: what the label-A reader reads.
const SERVICE_A: ObjectID = ObjectID.generate();
// Owned by the caller: what the Owned reader reads.
const SERVICE_B: ObjectID = ObjectID.generate();
// Carries label C: what the block takes away.
const SERVICE_C: ObjectID = ObjectID.generate();

const LABEL_A: ObjectID = ObjectID.generate();
const LABEL_C: ObjectID = ObjectID.generate();

const NO_RESOURCE: string = TelemetryReadScopeUtil.NO_RESOURCE_ID;

type PrincipalName =
  | "project-wide"
  | "label A"
  | "owned"
  | "project-wide, label C blocked";

const PRINCIPALS: Array<PrincipalName> = [
  "project-wide",
  "label A",
  "owned",
  "project-wide, label C blocked",
];

// What each reader's reads keep and leave out, as sorted id strings.
interface ExpectedFilter {
  serviceIds: Array<string>;
  excludedServiceIds: Array<string>;
}

function sortedIds(...ids: Array<ObjectID | string>): Array<string> {
  return ids
    .map((id: ObjectID | string) => {
      return id.toString();
    })
    .sort();
}

const EXPECTED: Record<PrincipalName, ExpectedFilter> = {
  "project-wide": { serviceIds: [], excludedServiceIds: [] },
  "label A": { serviceIds: sortedIds(SERVICE_A), excludedServiceIds: [] },
  owned: {
    serviceIds: sortedIds(SERVICE_B, PROJECT_ID),
    excludedServiceIds: [],
  },
  "project-wide, label C blocked": {
    serviceIds: [],
    excludedServiceIds: sortedIds(SERVICE_C),
  },
};

/*
 * The same readers asking for services A and C by id: each keeps the ones
 * they may read, and a reader who may read neither matches nothing.
 */
const EXPECTED_WHEN_ASKING_FOR_A_AND_C: Record<PrincipalName, ExpectedFilter> =
  {
    "project-wide": {
      serviceIds: sortedIds(SERVICE_A, SERVICE_C),
      excludedServiceIds: [],
    },
    "label A": { serviceIds: sortedIds(SERVICE_A), excludedServiceIds: [] },
    owned: { serviceIds: [NO_RESOURCE], excludedServiceIds: [] },
    "project-wide, label C blocked": {
      serviceIds: sortedIds(SERVICE_A),
      excludedServiceIds: sortedIds(SERVICE_C),
    },
  };

function row(
  permission: Permission,
  data: {
    scope?: PermissionScope;
    labelIds?: Array<ObjectID>;
    isBlockPermission?: boolean;
  },
): UserPermission {
  return {
    _type: "UserPermission",
    permission: permission,
    scope: data.scope,
    labelIds: data.labelIds || [],
    isBlockPermission: data.isBlockPermission || false,
  };
}

function rowsFor(
  principal: PrincipalName,
  permission: Permission,
): Array<UserPermission> {
  switch (principal) {
    case "project-wide":
      return [row(permission, { scope: PermissionScope.All })];
    case "label A":
      return [
        row(permission, { scope: PermissionScope.Labels, labelIds: [LABEL_A] }),
      ];
    case "owned":
      return [row(permission, { scope: PermissionScope.Owned })];
    case "project-wide, label C blocked":
      return [
        row(permission, { scope: PermissionScope.All }),
        row(permission, { labelIds: [LABEL_C], isBlockPermission: true }),
      ];
  }
}

interface Principal {
  request: JSONObject;
  props: DatabaseCommonInteractionProps;
}

function principalFor(
  principal: PrincipalName,
  permission: Permission,
): Principal {
  const permissionMap: JSONObject = {
    [PROJECT_ID.toString()]: {
      _type: "UserTenantAccessPermission",
      projectId: PROJECT_ID,
      permissions: rowsFor(principal, permission),
    },
  } as unknown as JSONObject;

  return {
    request: {
      userType: UserType.User,
      tenantId: PROJECT_ID,
      userTenantAccessPermission: permissionMap,
      userAuthorization: { userId: USER_ID },
    } as unknown as JSONObject,
    props: {
      tenantId: PROJECT_ID,
      userId: USER_ID,
      userType: UserType.User,
      userTeamIds: [TEAM_ID],
      userTenantAccessPermission: permissionMap as never,
    },
  };
}

interface CallResult {
  thrownToNext: unknown;
  errorResponse: unknown;
}

function findRoute(method: string, uri: string): RecordedRoute {
  const route: RecordedRoute | undefined = recordedRoutes.find(
    (candidate: RecordedRoute): boolean => {
      return candidate.method === method && candidate.uri === uri;
    },
  );

  if (!route) {
    throw new Error(`Route not registered: ${method} ${uri}`);
  }

  return route;
}

/*
 * Runs a recorded route's chain from requireUserAuthentication on (index 0,
 * getUserMiddleware, only fills the session fields the request carries
 * here already).
 */
async function callRoute(data: {
  method?: string;
  uri: string;
  principal: Principal;
  body?: JSONObject;
  params?: Record<string, string>;
}): Promise<CallResult> {
  const route: RecordedRoute = findRoute(data.method || "POST", data.uri);

  const req: ExpressRequest = {
    ...data.principal.request,
    body: data.body || {},
    params: data.params || {},
    query: {},
    headers: { "user-agent": "jest-agent" },
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    headersSent: false,
    writableEnded: false,
    setHeader: (): void => {
      // no-op
    },
    write: (): boolean => {
      return true;
    },
    end: (): void => {
      // no-op
    },
    send: (): void => {
      // no-op
    },
    status: jest.fn().mockReturnThis(),
    json: jest.fn(),
  } as unknown as ExpressResponse;

  const outcome: CallResult = {
    thrownToNext: undefined,
    errorResponse: undefined,
  };

  for (let index: number = 1; index < route.handlers.length; index++) {
    const handler: RouterFunction | undefined = route.handlers[index];

    if (!handler) {
      break;
    }

    const step: { calledNext: boolean } = { calledNext: false };

    const next: NextFunction = ((error?: unknown): void => {
      step.calledNext = true;

      if (error) {
        outcome.thrownToNext = error;
      }
    }) as unknown as NextFunction;

    await handler(req, res, next);

    if (!step.calledNext || outcome.thrownToNext) {
      break;
    }
  }

  const errorCall: Array<unknown> | undefined = (
    Response.sendErrorResponse as unknown as jest.Mock
  ).mock.calls[0] as Array<unknown> | undefined;
  outcome.errorResponse = errorCall ? errorCall[2] : undefined;

  return outcome;
}

interface Spy {
  mock: { calls: Array<Array<unknown>> };
  mockImplementation: (implementation: (...args: Array<any>) => any) => unknown;
  mockResolvedValue: (value: unknown) => unknown;
}

function spyOn(target: unknown, method: string): Spy {
  return jest.spyOn(target as never, method as never) as unknown as Spy;
}

function idStrings(ids: unknown): Array<string> {
  if (!Array.isArray(ids)) {
    return [];
  }

  return (ids as Array<ObjectID | string>)
    .map((id: ObjectID | string) => {
      return id.toString();
    })
    .sort();
}

function filterOf(request: unknown): ExpectedFilter {
  const filter: TelemetryServiceFilter = (request ||
    {}) as TelemetryServiceFilter;

  return {
    serviceIds: idStrings(filter.serviceIds),
    excludedServiceIds: idStrings(filter.excludedServiceIds),
  };
}

const lookupMocks: Map<string, { user: MockFunction; model: MockFunction }> =
  new Map();

function mockRegistryLookups(): void {
  lookupMocks.clear();

  for (const [name, entry] of OwnerTableRegistry.entries()) {
    if (!entry.canOwnTelemetry || !entry.modelService) {
      continue;
    }

    const isService: boolean = name === "Service";

    const user: MockFunction = jest
      .spyOn(entry.ownerUserService, "findBy")
      .mockResolvedValue(
        isService ? [{ [entry.fkColumn]: SERVICE_B }] : ([] as never),
      ) as unknown as MockFunction;

    jest.spyOn(entry.ownerTeamService, "findBy").mockResolvedValue([] as never);

    const model: MockFunction = jest
      .spyOn(entry.modelService, "findBy")
      .mockImplementation((async (request: {
        query: Record<string, unknown>;
      }) => {
        if (!isService) {
          return [];
        }

        const labelIds: Array<string> = (
          (request.query["labels"] as Array<ObjectID>) || []
        ).map((id: ObjectID) => {
          return id.toString();
        });

        const ids: Array<ObjectID> = [];
        if (labelIds.includes(LABEL_A.toString())) {
          ids.push(SERVICE_A);
        }
        if (labelIds.includes(LABEL_C.toString())) {
          ids.push(SERVICE_C);
        }

        return ids.map((id: ObjectID) => {
          return { _id: id.toString() };
        });
      }) as never) as unknown as MockFunction;

    lookupMocks.set(name, { user, model });
  }
}

/*
 * One /telemetry/* route whose read is handed a service filter: how to
 * call it, the read it ends in, and where in that read the filter is.
 */
interface RouteCase {
  uri: string;
  // The grant every reader of this route holds (its scope varies).
  permission: Permission;
  body: JSONObject;
  // Whether the route takes the services to read in its body (serviceIds).
  takesServiceIds: boolean;
  // Installs the read the route ends in; returns the spy to inspect.
  stub: () => Spy;
  // The filter that read was handed, from its first call.
  filterFrom: (call: Array<unknown>) => unknown;
}

const LAST_HOUR: JSONObject = {
  startTime: new Date(Date.now() - 60 * 60 * 1000).toISOString(),
  endTime: new Date().toISOString(),
};

function aggregationCase(
  uri: string,
  service: unknown,
  method: string,
  body: JSONObject,
  result: unknown,
  takesServiceIds: boolean,
  permission: Permission = Permission.ProjectMember,
): RouteCase {
  return {
    uri,
    permission,
    body,
    takesServiceIds,
    stub: (): Spy => {
      const spy: Spy = spyOn(service, method);
      spy.mockResolvedValue(result);
      return spy;
    },
    filterFrom: (call: Array<unknown>): unknown => {
      return call[0];
    },
  };
}

function attributeCase(
  uri: string,
  method: "fetchAttributes" | "fetchAttributeValues",
  permission: Permission = Permission.ProjectMember,
): RouteCase {
  return {
    uri,
    permission,
    body: method === "fetchAttributeValues" ? { attributeKey: "k8s.pod" } : {},
    takesServiceIds: false,
    stub: (): Spy => {
      const spy: Spy = spyOn(TelemetryAttributeService, method);
      spy.mockResolvedValue([]);
      return spy;
    },
    filterFrom: (call: Array<unknown>): unknown => {
      return (call[0] as { serviceFilter?: unknown }).serviceFilter;
    },
  };
}

const ROUTE_CASES: Array<RouteCase> = [
  // Attribute pickers.
  attributeCase("/telemetry/logs/get-attributes", "fetchAttributes"),
  attributeCase("/telemetry/logs/get-attribute-values", "fetchAttributeValues"),
  attributeCase("/telemetry/traces/get-attributes", "fetchAttributes"),
  attributeCase(
    "/telemetry/traces/get-attribute-values",
    "fetchAttributeValues",
  ),
  attributeCase("/telemetry/metrics/get-attributes", "fetchAttributes"),
  attributeCase(
    "/telemetry/metrics/get-attribute-values",
    "fetchAttributeValues",
  ),
  attributeCase("/telemetry/exceptions/get-attributes", "fetchAttributes"),
  attributeCase(
    "/telemetry/exceptions/get-attribute-values",
    "fetchAttributeValues",
  ),
  attributeCase(
    "/telemetry/security-events/get-attributes",
    "fetchAttributes",
    Permission.SecurityViewer,
  ),
  attributeCase(
    "/telemetry/security-events/get-attribute-values",
    "fetchAttributeValues",
    Permission.SecurityViewer,
  ),
  // Logs.
  aggregationCase(
    "/telemetry/logs/histogram",
    LogAggregationService,
    "getHistogram",
    {},
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/logs/facets",
    LogAggregationService,
    "getFacetValues",
    { facetKeys: ["severityText"] },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/logs/analytics",
    LogAggregationService,
    "getAnalyticsTimeseries",
    {},
    [],
    true,
  ),
  /*
   * The sum, average, minimum, maximum and percentiles of a numeric
   * attribute (#7716) read through the same route, under the same scope: an
   * aggregate never takes in a log the caller may not read.
   */
  aggregationCase(
    "/telemetry/logs/analytics",
    LogAggregationService,
    "getAnalyticsTimeseries",
    {
      aggregation: "p95",
      aggregationField: "duration_ms",
      groupBy: ["primaryEntityId"],
    },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/logs/analytics",
    LogAggregationService,
    "getAnalyticsTopList",
    {
      chartType: "toplist",
      aggregation: "avg",
      aggregationField: "duration_ms",
      groupBy: ["http.route"],
    },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/logs/analytics",
    LogAggregationService,
    "getAnalyticsTable",
    {
      chartType: "table",
      aggregation: "max",
      aggregationField: "bytes",
      groupBy: ["severityText"],
    },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/logs/error-patterns",
    LogAggregationService,
    "getTopErrorPatterns",
    {},
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/logs/error-pattern-correlation",
    LogAggregationService,
    "getErrorPatternDetail",
    { pattern: "connection refused" },
    {
      timeline: [],
      attributes: [],
      resources: [],
      traces: [],
      coOccurringPatterns: [],
      samples: [],
      failedReads: [],
    },
    true,
  ),
  aggregationCase(
    "/telemetry/logs/export",
    LogAggregationService,
    "streamExportLogs",
    {},
    { columns: [], rowCount: 0 },
    true,
  ),
  aggregationCase(
    "/telemetry/logs/drop-filter-estimate",
    LogAggregationService,
    "getDropFilterEstimate",
    { filterQuery: "severityText = 'DEBUG'" },
    { totalLogs: 0, matchingLogs: 0, estimatedReductionPercent: 0 },
    true,
  ),

  // Traces.
  aggregationCase(
    "/telemetry/traces/histogram",
    TraceAggregationService,
    "getHistogram",
    {},
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/traces/facets",
    TraceAggregationService,
    "getFacetValuesFromSample",
    { facetKeys: ["kind"] },
    { kind: [] },
    true,
  ),
  aggregationCase(
    "/telemetry/traces/analytics",
    TraceAggregationService,
    "getAnalyticsTimeseries",
    {},
    [],
    true,
  ),
  // A mobile RUM application's Sessions tile (#9588).
  aggregationCase(
    "/telemetry/traces/session-count",
    TraceAggregationService,
    "getSessionCount",
    {},
    { sessions: 0, spans: 0 },
    true,
  ),

  // AI / LLM conversations: AI calls are trace spans.
  aggregationCase(
    "/telemetry/llm/conversations",
    LlmConversationService,
    "listConversations",
    { includeSummary: true },
    { summary: null, conversations: [], hasMore: false },
    true,
  ),
  aggregationCase(
    "/telemetry/llm/conversation",
    LlmConversationService,
    "getConversation",
    { key: "c:conv-1" },
    {
      key: "c:conv-1",
      kind: "conversation",
      conversationId: "conv-1",
      transcript: { steps: [] },
      truncated: false,
    },
    false,
  ),
  /*
   * The AI / LLM monitor form's preview. Its apps come as the monitor
   * step's own telemetryServiceIds, not serviceIds - pinned in the AI / LLM
   * describe below.
   */
  aggregationCase(
    "/telemetry/llm/answer-stats",
    LlmConversationService,
    "countAnswers",
    {},
    { answerCount: 0, badAnswerCount: 0 },
    false,
  ),
  /*
   * The AI / LLM Usage tab's GenAI metric figures (#5776): a metric read,
   * through the metric model's own access.
   */
  aggregationCase(
    "/telemetry/llm/metric-usage",
    LlmMetricUsageReader,
    "read",
    { dimension: "employee" },
    { totals: {}, groups: [], truncated: false },
    false,
  ),
  /*
   * The AI / LLM Usage tab (#6349): the AI calls and the usage metrics. Its
   * AI calls take the route's own scope (this matrix); its metrics take the
   * metric model's, pinned in the usage route's describe below.
   */
  aggregationCase(
    "/telemetry/llm/usage",
    LlmUsageReader,
    "read",
    { dimension: "employee" },
    emptyLlmUsageResponse(),
    false,
  ),
  /*
   * The AI / LLM setup check (#5776): its AI calls are spans; its metric and
   * log parts take their own scopes, pinned in the setup check's describe
   * below.
   */
  aggregationCase(
    "/telemetry/llm/setup-check",
    LlmSetupCheckReader,
    "read",
    {},
    { checkedAt: "", apps: null, metrics: null, connections: null },
    false,
  ),

  // Exceptions.
  aggregationCase(
    "/telemetry/exceptions/histogram",
    ExceptionAggregationService,
    "getHistogram",
    {},
    [],
    true,
  ),
  // The sessions a mobile app's crashes ended (#9588).
  aggregationCase(
    "/telemetry/exceptions/session-count",
    ExceptionAggregationService,
    "getSessionCount",
    { escaped: true, excludedExceptionTypes: ["ANR"] },
    { sessions: 0, occurrences: 0 },
    true,
  ),
  aggregationCase(
    "/telemetry/exceptions/facets",
    ExceptionAggregationService,
    "getFacetValues",
    { facetKeys: ["exceptionType"] },
    [],
    true,
  ),

  // Metrics.
  aggregationCase(
    "/telemetry/metrics/facets",
    MetricAggregationService,
    "getFacetValues",
    { facetKeys: ["primaryEntityId"] },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/metrics/for-trace",
    MetricAggregationService,
    "getMetricsForTrace",
    { traceId: "4bf92f3577b34da6a3ce929d0e0e4736" },
    [],
    false,
  ),
  {
    uri: "/telemetry/metrics/has-exemplars",
    permission: Permission.ProjectMember,
    body: { metricNames: ["http.server.duration"] },
    takesServiceIds: true,
    stub: (): Spy => {
      const spy: Spy = spyOn(MetricService, "checkMetricsHaveExemplars");
      spy.mockResolvedValue({});
      return spy;
    },
    filterFrom: (call: Array<unknown>): unknown => {
      return (call[0] as { serviceFilter?: unknown }).serviceFilter;
    },
  },

  // Profiles.
  aggregationCase(
    "/telemetry/profiles/flamegraph",
    ProfileAggregationService,
    "getFlamegraph",
    { ...LAST_HOUR },
    { name: "root", value: 0, children: [] },
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/function-list",
    ProfileAggregationService,
    "getFunctionList",
    { ...LAST_HOUR },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/service-activity",
    ProfileAggregationService,
    "getServiceActivity",
    {},
    [],
    false,
  ),
  aggregationCase(
    "/telemetry/profiles/diff-flamegraph",
    ProfileAggregationService,
    "getDiffFlamegraph",
    {
      baselineStartTime: LAST_HOUR["startTime"],
      baselineEndTime: LAST_HOUR["endTime"],
      comparisonStartTime: LAST_HOUR["startTime"],
      comparisonEndTime: LAST_HOUR["endTime"],
    },
    { name: "root", value: 0, children: [] },
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/function-focus",
    ProfileAggregationService,
    "getFunctionFocus",
    { ...LAST_HOUR, functionName: "handleRequest" },
    { callers: [], callees: [] },
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/breakdown",
    ProfileAggregationService,
    "getBreakdown",
    { ...LAST_HOUR, breakdownBy: "service" },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/function-comparison",
    ProfileAggregationService,
    "getFunctionComparison",
    {
      beforeStartTime: LAST_HOUR["startTime"],
      beforeEndTime: LAST_HOUR["endTime"],
      afterStartTime: LAST_HOUR["startTime"],
      afterEndTime: LAST_HOUR["endTime"],
    },
    {
      changes: [],
      before: { windowTotal: 0, windowSampleCount: 0, truncated: false },
      after: { windowTotal: 0, windowSampleCount: 0, truncated: false },
      isFooted: false,
    },
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/profile-types",
    ProfileAggregationService,
    "getProfileTypeActivity",
    { ...LAST_HOUR },
    [],
    true,
  ),
  aggregationCase(
    "/telemetry/profiles/trace-presence",
    ProfileAggregationService,
    "getTracePresence",
    { traceId: "4bf92f3577b34da6a3ce929d0e0e4736" },
    { sampleCount: 0 },
    false,
  ),
];

let currentPrincipal: Principal;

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
  mockRegistryLookups();

  // Every request carries its own props, as a real request does.
  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation((async () => {
      return { ...currentPrincipal.props };
    }) as never);

  // The resource facets list one row each, so their counts are read.
  spyOn(ResourceFacetResolver, "listEntities").mockImplementation(
    async (
      _projectId: ObjectID,
      specs: Array<ResourceFacetListSpec>,
    ): Promise<Record<string, Array<ResourceFacetEntity>>> => {
      return Object.fromEntries(
        specs.map((spec: ResourceFacetListSpec) => {
          return [
            spec.facetKey,
            [{ id: SERVICE_A.toString(), displayName: "Service A" }],
          ];
        }),
      ) as Record<string, Array<ResourceFacetEntity>>;
    },
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(ROUTE_CASES)("$uri", (routeCase: RouteCase) => {
  test.each(PRINCIPALS)(
    "a %s reader's read keeps exactly the services they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, routeCase.permission);
      const read: Spy = routeCase.stub();

      const result: CallResult = await callRoute({
        uri: routeCase.uri,
        principal: currentPrincipal,
        body: routeCase.body,
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();
      expect(read.mock.calls.length).toBeGreaterThan(0);

      for (const call of read.mock.calls) {
        expect(filterOf(routeCase.filterFrom(call))).toEqual(
          EXPECTED[principalName],
        );
      }
    },
  );

  if (routeCase.takesServiceIds) {
    test.each(PRINCIPALS)(
      "a %s reader asking for services by id keeps only those they may read",
      async (principalName: PrincipalName) => {
        currentPrincipal = principalFor(principalName, routeCase.permission);
        const read: Spy = routeCase.stub();

        await callRoute({
          uri: routeCase.uri,
          principal: currentPrincipal,
          body: {
            ...routeCase.body,
            serviceIds: [SERVICE_A.toString(), SERVICE_C.toString()],
          },
        });

        expect(read.mock.calls.length).toBeGreaterThan(0);
        expect(filterOf(routeCase.filterFrom(read.mock.calls[0]!))).toEqual(
          EXPECTED_WHEN_ASKING_FOR_A_AND_C[principalName],
        );
      },
    );
  }
});

/*
 * The *AllOperationalResources wildcard is a grant over the whole project on
 * every telemetry model (Log, Span, Metric, ExceptionInstance, Profile,
 * ProfileSample are operational resources), so a caller holding only it
 * reads every service - on each route whose guard lets it in. Security
 * events are not operational resources: their routes do not take it.
 */
describe("a caller holding only the operational-resource wildcard", () => {
  const WILDCARD_CASES: Array<RouteCase> = ROUTE_CASES.filter(
    (routeCase: RouteCase): boolean => {
      return !routeCase.uri.startsWith("/telemetry/security-events/");
    },
  );

  test("is checked on every route but the security event ones", () => {
    expect(WILDCARD_CASES.length).toBe(ROUTE_CASES.length - 2);
    expect(
      WILDCARD_CASES.some((routeCase: RouteCase): boolean => {
        return routeCase.uri.startsWith("/telemetry/profiles/");
      }),
    ).toBe(true);
  });

  test.each(
    WILDCARD_CASES.map((routeCase: RouteCase) => {
      return [routeCase.uri, routeCase] as [string, RouteCase];
    }),
  )("%s reads every service", async (_uri: string, routeCase: RouteCase) => {
    currentPrincipal = principalFor(
      "project-wide",
      Permission.ReadAllOperationalResources,
    );
    const read: Spy = routeCase.stub();

    const result: CallResult = await callRoute({
      uri: routeCase.uri,
      principal: currentPrincipal,
      body: routeCase.body,
    });

    expect(result.thrownToNext).toBeUndefined();
    expect(result.errorResponse).toBeUndefined();
    expect(read.mock.calls.length).toBeGreaterThan(0);

    for (const call of read.mock.calls) {
      expect(filterOf(routeCase.filterFrom(call))).toEqual(
        EXPECTED["project-wide"],
      );
    }
  });
});

describe("resource facet listings follow the same scope", () => {
  test.each(PRINCIPALS)(
    "the services listed to a %s reader are the ones they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      spyOn(LogAggregationService, "getFacetValues").mockResolvedValue([]);

      await callRoute({
        uri: "/telemetry/logs/facets",
        principal: currentPrincipal,
        body: { facetKeys: ["primaryEntityId"] },
      });

      const listEntities: Spy = ResourceFacetResolver.listEntities as never;
      const specs: Array<ResourceFacetListSpec> = listEntities.mock
        .calls[0]![1] as Array<ResourceFacetListSpec>;
      const scope: TelemetryReadScope = specs[0]!.scope!;

      const expected: ExpectedFilter = EXPECTED[principalName];
      expect(sortedIds(...(scope.blockedIds || []))).toEqual(
        expected.excludedServiceIds,
      );
      expect(
        scope.readableIds === null ? [] : sortedIds(...scope.readableIds),
      ).toEqual(expected.serviceIds);
    },
  );
});

describe("/telemetry/logs/context", () => {
  const SERVICES: Record<string, ObjectID> = {
    "service A": SERVICE_A,
    "service B": SERVICE_B,
    "service C": SERVICE_C,
  };

  test.each([
    ["project-wide", "service C", "reads them"],
    ["label A", "service A", "reads them"],
    ["label A", "service B", "reads none"],
    ["owned", "service B", "reads them"],
    ["owned", "service A", "reads none"],
    ["project-wide, label C blocked", "service A", "reads them"],
    ["project-wide, label C blocked", "service C", "reads none"],
  ] as Array<[PrincipalName, string, "reads them" | "reads none"]>)(
    "a %s reader asking for the lines around a log of %s %s",
    async (
      principalName: PrincipalName,
      serviceName: string,
      outcome: "reads them" | "reads none",
    ) => {
      const serviceId: ObjectID = SERVICES[serviceName]!;
      const readable: boolean = outcome === "reads them";
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const read: Spy = spyOn(LogAggregationService, "getLogContext");
      read.mockResolvedValue({ before: [{ body: "x" }], after: [] });

      await callRoute({
        uri: "/telemetry/logs/context",
        principal: currentPrincipal,
        body: {
          logId: "log-1",
          primaryEntityId: serviceId.toString(),
          time: new Date().toISOString(),
        },
      });

      expect(read.mock.calls.length).toBe(readable ? 1 : 0);

      if (!readable) {
        // Answered as a resource with no logs: nothing before or after.
        const body: JSONObject = (
          Response.sendJsonObjectResponse as unknown as jest.Mock
        ).mock.calls[0]![2] as JSONObject;
        expect(body).toEqual({ before: [], after: [] });
      }
    },
  );
});

/*
 * Profiles have no attribute keys to offer, so their attribute picker
 * answers with none and works out nothing about the caller's scope.
 */
describe("/telemetry/profiles/get-attributes", () => {
  test.each(PRINCIPALS)(
    "a %s reader gets no attributes, and nothing is looked up",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const fetchAttributes: Spy = spyOn(
        TelemetryAttributeService,
        "fetchAttributes",
      );
      const getServiceFilter: Spy = spyOn(
        TelemetryReadAccess,
        "getServiceFilter",
      );

      const result: CallResult = await callRoute({
        uri: "/telemetry/profiles/get-attributes",
        principal: currentPrincipal,
        body: {},
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();
      expect(fetchAttributes.mock.calls.length).toBe(0);
      expect(getServiceFilter.mock.calls.length).toBe(0);

      const body: JSONObject = (
        Response.sendJsonObjectResponse as unknown as jest.Mock
      ).mock.calls[0]![2] as JSONObject;
      expect(body).toEqual({ attributes: [] });
    },
  );
});

describe("/telemetry/profiles/:profileId/pprof", () => {
  test.each(PRINCIPALS)(
    "a %s reader's profile lookup is narrowed to the services they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const profileRead: Spy = spyOn(ProfileService, "findBy");
      profileRead.mockResolvedValue([]);
      const sampleRead: Spy = spyOn(ProfileSampleService, "findBy");
      sampleRead.mockResolvedValue([]);

      const result: CallResult = await callRoute({
        method: "GET",
        uri: "/telemetry/profiles/:profileId/pprof",
        principal: currentPrincipal,
        params: { profileId: "profile-1" },
      });

      // Nothing matched: answered as a profile that does not exist.
      expect(String(result.errorResponse)).toContain("Profile not found");
      expect(sampleRead.mock.calls.length).toBe(0);

      const query: Record<string, unknown> = (
        profileRead.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(query["profileId"]).toBe("profile-1");

      const expected: ExpectedFilter = EXPECTED[principalName];
      const operator: unknown = query["primaryEntityId"];

      if (expected.serviceIds.length > 0) {
        expect(operator).toBeInstanceOf(Includes);
        expect(sortedIds(...(operator as Includes).values.map(String))).toEqual(
          expected.serviceIds,
        );
      } else if (expected.excludedServiceIds.length > 0) {
        expect(operator).toBeInstanceOf(IncludesNone);
        expect(
          sortedIds(...(operator as IncludesNone).values.map(String)),
        ).toEqual(expected.excludedServiceIds);
      } else {
        expect(operator).toBeUndefined();
      }
    },
  );

  // When the profile ran, as ProfileAggregationService.getProfileSampleTime answers it.
  const RAN_FROM: Date = new Date("2026-11-23T11:10:00.000Z");
  const RAN_TO: Date = new Date("2026-11-23T11:30:45.000Z");

  function foundProfile(): Profile {
    const profile: Profile = new Profile();
    profile.profileId = "profile-1";
    profile.profileType = "cpu";
    profile.startTime = new Date("2026-11-23T11:20:00.000Z");
    profile.endTime = new Date("2026-11-23T11:20:45.000Z");
    return profile;
  }

  test.each(PRINCIPALS)(
    "a %s reader's download of a profile found reads its samples over when it ran, narrowed as before (#12260)",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      spyOn(ProfileService, "findBy").mockResolvedValue([foundProfile()]);
      const sampleTime: Spy = spyOn(
        ProfileAggregationService,
        "getProfileSampleTime",
      );
      sampleTime.mockResolvedValue({ startTime: RAN_FROM, endTime: RAN_TO });
      const sampleRead: Spy = spyOn(ProfileSampleService, "findBy");
      sampleRead.mockResolvedValue([]);

      const result: CallResult = await callRoute({
        method: "GET",
        uri: "/telemetry/profiles/:profileId/pprof",
        principal: currentPrincipal,
        params: { profileId: "profile-1" },
      });

      expect(result.errorResponse).toBeUndefined();
      expect(result.thrownToNext).toBeUndefined();

      // Its time, by its id alone: the caller may read the profile.
      expect(sampleTime.mock.calls).toHaveLength(1);
      const lookup: Record<string, unknown> = sampleTime.mock
        .calls[0]![0] as Record<string, unknown>;
      expect(Object.keys(lookup).sort()).toEqual(["profileId", "projectId"]);
      expect(String(lookup["projectId"])).toBe(PROJECT_ID.toString());
      expect(lookup["profileId"]).toBe("profile-1");

      expect(sampleRead.mock.calls).toHaveLength(1);
      const query: Record<string, unknown> = (
        sampleRead.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(query["profileId"]).toBe("profile-1");
      expect(query["time"]).toBeInstanceOf(InBetween);
      expect((query["time"] as InBetween<Date>).startValue).toEqual(RAN_FROM);
      expect((query["time"] as InBetween<Date>).endValue).toEqual(RAN_TO);

      const expected: ExpectedFilter = EXPECTED[principalName];
      const operator: unknown = query["primaryEntityId"];

      if (expected.serviceIds.length > 0) {
        expect(operator).toBeInstanceOf(Includes);
        expect(sortedIds(...(operator as Includes).values.map(String))).toEqual(
          expected.serviceIds,
        );
      } else if (expected.excludedServiceIds.length > 0) {
        expect(operator).toBeInstanceOf(IncludesNone);
        expect(
          sortedIds(...(operator as IncludesNone).values.map(String)),
        ).toEqual(expected.excludedServiceIds);
      } else {
        expect(operator).toBeUndefined();
      }
    },
  );

  test("a profile whose time is not found has its samples read by its id, as before", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    spyOn(ProfileService, "findBy").mockResolvedValue([foundProfile()]);
    spyOn(ProfileAggregationService, "getProfileSampleTime").mockResolvedValue(
      null,
    );
    const sampleRead: Spy = spyOn(ProfileSampleService, "findBy");
    sampleRead.mockResolvedValue([]);

    const result: CallResult = await callRoute({
      method: "GET",
      uri: "/telemetry/profiles/:profileId/pprof",
      principal: currentPrincipal,
      params: { profileId: "profile-1" },
    });

    expect(result.errorResponse).toBeUndefined();
    expect(result.thrownToNext).toBeUndefined();

    const query: Record<string, unknown> = (
      sampleRead.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;
    expect(Object.keys(query).sort()).toEqual(["profileId", "projectId"]);
  });

  test("a profile not found looks no time up", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    spyOn(ProfileService, "findBy").mockResolvedValue([]);
    const sampleTime: Spy = spyOn(
      ProfileAggregationService,
      "getProfileSampleTime",
    );
    sampleTime.mockResolvedValue({ startTime: RAN_FROM, endTime: RAN_TO });

    const result: CallResult = await callRoute({
      method: "GET",
      uri: "/telemetry/profiles/:profileId/pprof",
      principal: currentPrincipal,
      params: { profileId: "profile-1" },
    });

    expect(String(result.errorResponse)).toContain("Profile not found");
    expect(sampleTime.mock.calls).toHaveLength(0);
  });
});

describe("/telemetry/profiles/monitor-preview", () => {
  test.each(PRINCIPALS)(
    "a %s reader's preview counts and measures only the services they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const count: Spy = spyOn(ProfileService, "countBy");
      count.mockResolvedValue(new PositiveNumber(3));
      const activity: Spy = spyOn(
        ProfileAggregationService,
        "getProfileTypeActivity",
      );
      activity.mockResolvedValue([]);
      const share: Spy = spyOn(ProfileAggregationService, "getStackShare");
      share.mockResolvedValue({
        matchedValue: 25,
        windowTotal: 100,
        windowSampleCount: 40,
        sharePercent: 25,
      });

      await callRoute({
        uri: "/telemetry/profiles/monitor-preview",
        principal: currentPrincipal,
        body: {
          functionName: "parseOrder",
          profileTypes: ["cpu"],
          lastXSecondsOfProfiles: 300,
          telemetryServiceIds: [],
          attributes: {},
          profileType: "",
        },
      });

      const expected: ExpectedFilter = EXPECTED[principalName];

      const expectScoped: (query: Record<string, unknown>) => void = (
        query: Record<string, unknown>,
      ): void => {
        const operator: unknown = query["primaryEntityId"];

        if (expected.serviceIds.length > 0) {
          expect(operator).toBeInstanceOf(Includes);
          expect(
            sortedIds(...(operator as Includes).values.map(String)),
          ).toEqual(expected.serviceIds);
        } else if (expected.excludedServiceIds.length > 0) {
          expect(operator).toBeInstanceOf(IncludesNone);
          expect(
            sortedIds(...(operator as IncludesNone).values.map(String)),
          ).toEqual(expected.excludedServiceIds);
        } else {
          expect(operator).toBeUndefined();
        }
      };

      // The profile count reads the scoped query, in the caller's project.
      const countQuery: Record<string, unknown> = (
        count.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(String(countQuery["projectId"])).toBe(PROJECT_ID.toString());
      expectScoped(countQuery);

      // The function's share reads the same profiles.
      expectScoped(
        (share.mock.calls[0]![0] as { profileQuery: Record<string, unknown> })
          .profileQuery,
      );
    },
  );
});

/*
 * The Profiles overview's service hot spots (#12259) read every service asked
 * for at once: the read keeps to the ones the caller may read, and the
 * answer names only those, each under the id it was asked by - never a
 * service the caller did not ask for, never the no-resource id a reader who
 * may read none of them is read with.
 */
describe("/telemetry/profiles/service-hot-spots", () => {
  const URI: string = "/telemetry/profiles/service-hot-spots";

  // The read answers every service it is handed, as the real one does.
  function stubHotSpots(): Spy {
    const read: Spy = spyOn(ProfileAggregationService, "getServiceHotSpots");

    read.mockImplementation(
      async (request: { serviceIds: Array<ObjectID> }) => {
        return request.serviceIds.map((serviceId: ObjectID) => {
          return {
            serviceId: serviceId.toString(),
            functions: [],
            windowTotal: 7,
            windowSampleCount: 3,
            truncated: false,
          };
        });
      },
    );

    return read;
  }

  function answeredServices(): Array<string> {
    const body: JSONObject = (
      Response.sendJsonObjectResponse as unknown as jest.Mock
    ).mock.calls[0]![2] as JSONObject;

    return (body["services"] as Array<JSONObject>)
      .map((service: JSONObject): string => {
        return String(service["serviceId"]);
      })
      .sort();
  }

  test.each(PRINCIPALS)(
    "a %s reader asking for services A and C reads, and hears of, only those they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const read: Spy = stubHotSpots();

      const result: CallResult = await callRoute({
        uri: URI,
        principal: currentPrincipal,
        body: {
          ...LAST_HOUR,
          serviceIds: [SERVICE_A.toString(), SERVICE_C.toString()],
        },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();
      // One read, whatever the number of services.
      expect(read.mock.calls.length).toBe(1);
      expect(filterOf(read.mock.calls[0]![0])).toEqual(
        EXPECTED_WHEN_ASKING_FOR_A_AND_C[principalName],
      );
      expect(answeredServices()).toEqual(
        EXPECTED_WHEN_ASKING_FOR_A_AND_C[principalName].serviceIds.filter(
          (id: string): boolean => {
            return id !== NO_RESOURCE;
          },
        ),
      );
    },
  );

  test("reads the window and the profile types asked for", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubHotSpots();

    await callRoute({
      uri: URI,
      principal: currentPrincipal,
      body: {
        ...LAST_HOUR,
        serviceIds: [SERVICE_A.toString()],
        profileTypes: ["cpu", "samples", ""],
      },
    });

    const request: JSONObject = read.mock.calls[0]![0] as JSONObject;

    expect(String(request["projectId"])).toBe(PROJECT_ID.toString());
    expect((request["startTime"] as Date).toISOString()).toBe(
      LAST_HOUR["startTime"],
    );
    expect((request["endTime"] as Date).toISOString()).toBe(
      LAST_HOUR["endTime"],
    );
    expect(request["profileTypes"]).toEqual(["cpu", "samples"]);
  });

  test("a service asked for in capitals, or twice, is read once and answered under the id it was first asked by", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubHotSpots();
    const asked: string = SERVICE_A.toString().toUpperCase();

    await callRoute({
      uri: URI,
      principal: currentPrincipal,
      body: { ...LAST_HOUR, serviceIds: [asked, SERVICE_A.toString()] },
    });

    expect(filterOf(read.mock.calls[0]![0]).serviceIds).toEqual([
      SERVICE_A.toString(),
    ]);
    expect(answeredServices()).toEqual([asked]);
  });

  test.each([
    { name: "no services", serviceIds: undefined },
    { name: "an empty list", serviceIds: [] },
    { name: "no id among them", serviceIds: ["", 7, null] },
    {
      name: "more services than one read answers",
      serviceIds: [
        SERVICE_A,
        SERVICE_B,
        SERVICE_C,
        ObjectID.generate(),
        ObjectID.generate(),
        ObjectID.generate(),
        ObjectID.generate(),
      ].map((id: ObjectID): string => {
        return id.toString();
      }),
    },
  ])(
    "$name: refused, and nothing read",
    async ({ serviceIds }: { serviceIds: unknown }) => {
      currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
      const read: Spy = stubHotSpots();

      const result: CallResult = await callRoute({
        uri: URI,
        principal: currentPrincipal,
        body: {
          ...LAST_HOUR,
          ...(serviceIds !== undefined && {
            serviceIds: serviceIds as JSONObject,
          }),
        },
      });

      expect(result.errorResponse).toBeInstanceOf(BadDataException);
      expect(String((result.errorResponse as Error).message)).toMatch(
        /^[A-Z].*\.$/,
      );
      expect(read.mock.calls.length).toBe(0);
    },
  );
});

/*
 * A Logs, Traces or Exceptions monitor's rule preview counts the monitor's
 * own query per window (TelemetryRulePreviewService): the read it hands
 * ClickHouse must keep to the services the reader may read, whatever
 * services the monitor names.
 */
describe("/telemetry/{logs,traces,exceptions}/monitor-preview", () => {
  type PreviewCase = {
    uri: string;
    service: unknown;
    body: JSONObject;
  };

  const PREVIEW_CASES: Array<PreviewCase> = [
    {
      uri: "/telemetry/logs/monitor-preview",
      service: LogService,
      body: {
        body: "payment declined",
        severityTexts: ["Error"],
        telemetryServiceIds: [],
        attributes: {},
        lastXSecondsOfLogs: 300,
      },
    },
    {
      uri: "/telemetry/traces/monitor-preview",
      service: SpanService,
      body: {
        spanName: "POST /api/checkout",
        spanStatuses: [2],
        telemetryServiceIds: [],
        attributes: {},
        lastXSecondsOfSpans: 300,
      },
    },
    {
      uri: "/telemetry/exceptions/monitor-preview",
      service: ExceptionInstanceService,
      body: {
        message: "",
        exceptionTypes: ["TypeError"],
        telemetryServiceIds: [],
        lastXSecondsOfExceptions: 300,
      },
    },
  ];

  describe.each(PREVIEW_CASES)("$uri", (previewCase: PreviewCase) => {
    test.each(PRINCIPALS)(
      `${previewCase.uri}: a %s reader's preview counts only the services they may read`,
      async (principalName: PrincipalName) => {
        currentPrincipal = principalFor(
          principalName,
          Permission.ProjectMember,
        );
        const count: Spy = spyOn(previewCase.service, "countPerWindow");
        count.mockResolvedValue([]);
        spyOn(
          TelemetryExceptionService,
          "getResolvedOrArchivedFingerprints",
        ).mockResolvedValue([]);

        const result: CallResult = await callRoute({
          uri: previewCase.uri,
          principal: currentPrincipal,
          body: previewCase.body,
        });

        expect(result.thrownToNext).toBeUndefined();
        expect(result.errorResponse).toBeUndefined();

        const query: Record<string, unknown> = (
          count.mock.calls[0]![0] as { query: Record<string, unknown> }
        ).query;

        expect(String(query["projectId"])).toBe(PROJECT_ID.toString());

        const operator: unknown = query["primaryEntityId"];
        const expected: ExpectedFilter = EXPECTED[principalName];

        if (expected.serviceIds.length > 0) {
          expect(operator).toBeInstanceOf(Includes);
          expect(
            sortedIds(...(operator as Includes).values.map(String)),
          ).toEqual(expected.serviceIds);
        } else if (expected.excludedServiceIds.length > 0) {
          expect(operator).toBeInstanceOf(IncludesNone);
          expect(
            sortedIds(...(operator as IncludesNone).values.map(String)),
          ).toEqual(expected.excludedServiceIds);
        } else {
          expect(operator).toBeUndefined();
        }
      },
    );

    test(`${previewCase.uri}: services the monitor names that the reader may not read are left out`, async () => {
      currentPrincipal = principalFor("label A", Permission.ProjectMember);
      const count: Spy = spyOn(previewCase.service, "countPerWindow");
      count.mockResolvedValue([]);
      spyOn(
        TelemetryExceptionService,
        "getResolvedOrArchivedFingerprints",
      ).mockResolvedValue([]);

      await callRoute({
        uri: previewCase.uri,
        principal: currentPrincipal,
        body: {
          ...previewCase.body,
          telemetryServiceIds: [
            { _type: "ObjectID", value: SERVICE_A.toString() },
            { _type: "ObjectID", value: SERVICE_C.toString() },
          ],
        },
      });

      const query: Record<string, unknown> = (
        count.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;

      expect(
        sortedIds(...(query["primaryEntityId"] as Includes).values.map(String)),
      ).toEqual(sortedIds(SERVICE_A));
    });

    test(`${previewCase.uri}: a window that is not a number is refused before anything is read`, async () => {
      currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
      const count: Spy = spyOn(previewCase.service, "countPerWindow");
      count.mockResolvedValue([]);

      const windowKey: string = Object.keys(previewCase.body).find(
        (key: string) => {
          return key.startsWith("lastXSeconds");
        },
      )!;

      const result: CallResult = await callRoute({
        uri: previewCase.uri,
        principal: currentPrincipal,
        body: { ...previewCase.body, [windowKey]: "soon" },
      });

      expect(result.thrownToNext).toBeInstanceOf(BadDataException);
      expect(count.mock.calls).toHaveLength(0);
    });
  });
});

/*
 * The list under an Exceptions monitor form's "Matching exceptions" reads
 * the form's query, less the exceptions the monitor does not count
 * (TelemetryRulePreviewService.listExceptions, #12661): what it counts per
 * fingerprint and the page it reads must keep to the services the reader
 * may read, and to the reader's project, whatever the query names.
 */
describe("/telemetry/exceptions/monitor-preview/list", () => {
  const URI: string = "/telemetry/exceptions/monitor-preview/list";

  const BODY: JSONObject = {
    query: {
      exceptionType: { _type: "Includes", value: ["TypeError"] },
      // Another project's id: the reader's own is read.
      projectId: { _type: "ObjectID", value: SERVICE_C.toString() },
    },
    select: { message: true, time: true },
    sort: { time: "Descending" },
    exceptionMonitor: {
      includeResolved: false,
      includeArchived: false,
      telemetryServiceIds: [],
    },
  };

  test.each(PRINCIPALS)(
    `${URI}: a %s reader's list counts and reads only the services they may read`,
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const count: Spy = spyOn(ExceptionInstanceService, "countByFingerprint");
      count.mockResolvedValue(
        new Map<string, number>([
          ["fingerprint-open", 3],
          ["fingerprint-resolved", 2],
        ]),
      );
      const find: Spy = spyOn(ExceptionInstanceService, "findBy");
      find.mockResolvedValue([]);
      spyOn(
        TelemetryExceptionService,
        "getResolvedOrArchivedFingerprints",
      ).mockResolvedValue(["fingerprint-resolved"]);

      const result: CallResult = await callRoute({
        uri: URI,
        principal: currentPrincipal,
        body: BODY,
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();
      expect(count.mock.calls).toHaveLength(1);
      expect(find.mock.calls).toHaveLength(1);

      const expected: ExpectedFilter = EXPECTED[principalName];

      for (const call of [count.mock.calls[0]!, find.mock.calls[0]!]) {
        const query: Record<string, unknown> = (
          call[0] as { query: Record<string, unknown> }
        ).query;

        expect(String(query["projectId"])).toBe(PROJECT_ID.toString());

        const operator: unknown = query["primaryEntityId"];

        if (expected.serviceIds.length > 0) {
          expect(operator).toBeInstanceOf(Includes);
          expect(
            sortedIds(...(operator as Includes).values.map(String)),
          ).toEqual(expected.serviceIds);
        } else if (expected.excludedServiceIds.length > 0) {
          expect(operator).toBeInstanceOf(IncludesNone);
          expect(
            sortedIds(...(operator as IncludesNone).values.map(String)),
          ).toEqual(expected.excludedServiceIds);
        } else {
          expect(operator).toBeUndefined();
        }
      }

      // The page leaves out the resolved one the window holds, by name.
      const pageQuery: Record<string, unknown> = (
        find.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;

      expect(pageQuery["fingerprint"]).toBeInstanceOf(IncludesNone);
      expect((pageQuery["fingerprint"] as IncludesNone).values).toEqual([
        "fingerprint-resolved",
      ]);
    },
  );
});

describe("a block with no labels", () => {
  test("refuses a telemetry read before anything is read", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    (
      currentPrincipal.props.userTenantAccessPermission![PROJECT_ID.toString()]!
        .permissions as Array<UserPermission>
    ).push(
      row(Permission.ReadTelemetryServiceLog, { isBlockPermission: true }),
    );
    const read: Spy = spyOn(LogAggregationService, "getHistogram");
    read.mockResolvedValue([]);

    const result: CallResult = await callRoute({
      uri: "/telemetry/logs/histogram",
      principal: currentPrincipal,
      body: {},
    });

    expect(result.thrownToNext ?? result.errorResponse).toBeDefined();
    expect(read.mock.calls.length).toBe(0);
  });
});

describe("/telemetry/exceptions/resolve-stack-trace", () => {
  const FRAMES: Array<JSONObject> = [
    {
      fileName: "https://app.example.com/main.js",
      lineNumber: 1,
      columnNumber: 10,
    },
  ];

  const SERVICES: Record<string, ObjectID> = {
    "service A": SERVICE_A,
    "service B": SERVICE_B,
    "service C": SERVICE_C,
  };

  test.each([
    ["label A", "service A", "resolves them"],
    ["label A", "service B", "leaves them as they came"],
    ["owned", "service B", "resolves them"],
    ["project-wide, label C blocked", "service C", "leaves them as they came"],
  ] as Array<[PrincipalName, string, string]>)(
    "a %s reader's frames of %s: the server %s",
    async (
      principalName: PrincipalName,
      serviceName: string,
      outcome: string,
    ) => {
      const serviceId: ObjectID = SERVICES[serviceName]!;
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const resolve: Spy = spyOn(
        TelemetrySourceMapService,
        "resolveFramesForService",
      );
      resolve.mockResolvedValue({
        frames: [],
        resolvedCount: 1,
        sourceMapCount: 1,
        sourceMapsSkippedForSize: 0,
      });

      await callRoute({
        uri: "/telemetry/exceptions/resolve-stack-trace",
        principal: currentPrincipal,
        body: {
          serviceId: serviceId.toString(),
          serviceVersion: "1.0.0",
          frames: FRAMES,
        },
      });

      const body: JSONObject = (
        Response.sendJsonObjectResponse as unknown as jest.Mock
      ).mock.calls[0]![2] as JSONObject;

      if (outcome === "resolves them") {
        expect(resolve.mock.calls.length).toBe(1);
        expect(body["resolvedCount"]).toBe(1);
      } else {
        // As a service with no source maps answers: every frame as it came.
        expect(resolve.mock.calls.length).toBe(0);
        expect(body["resolvedCount"]).toBe(0);
        expect(body["sourceMapCount"]).toBe(0);
        expect((body["frames"] as Array<JSONObject>)[0]!["resolved"]).toBe(
          false,
        );
      }
    },
  );
});

/*
 * The trace health card reads one service, named in the body: its spans
 * under the caller's span scope, and its logs only when the caller may read
 * them (null otherwise, and the report has no log number). A service the
 * caller may not read reads nothing at all.
 */
describe("/telemetry/traces/health", () => {
  interface ExpectedHealthRead {
    spans: ExpectedFilter;
    // null: the logs are not read.
    logs: ExpectedFilter | null;
  }

  const READ_OF_A: Record<PrincipalName, ExpectedHealthRead> = {
    "project-wide": {
      spans: { serviceIds: sortedIds(SERVICE_A), excludedServiceIds: [] },
      logs: { serviceIds: sortedIds(SERVICE_A), excludedServiceIds: [] },
    },
    "label A": {
      spans: { serviceIds: sortedIds(SERVICE_A), excludedServiceIds: [] },
      logs: { serviceIds: sortedIds(SERVICE_A), excludedServiceIds: [] },
    },
    owned: {
      spans: { serviceIds: [NO_RESOURCE], excludedServiceIds: [] },
      logs: null,
    },
    "project-wide, label C blocked": {
      spans: {
        serviceIds: sortedIds(SERVICE_A),
        excludedServiceIds: sortedIds(SERVICE_C),
      },
      logs: {
        serviceIds: sortedIds(SERVICE_A),
        excludedServiceIds: sortedIds(SERVICE_C),
      },
    },
  };

  const READ_OF_C: Record<PrincipalName, ExpectedHealthRead> = {
    "project-wide": {
      spans: { serviceIds: sortedIds(SERVICE_C), excludedServiceIds: [] },
      logs: { serviceIds: sortedIds(SERVICE_C), excludedServiceIds: [] },
    },
    "label A": {
      spans: { serviceIds: [NO_RESOURCE], excludedServiceIds: [] },
      logs: null,
    },
    owned: {
      spans: { serviceIds: [NO_RESOURCE], excludedServiceIds: [] },
      logs: null,
    },
    "project-wide, label C blocked": {
      spans: {
        serviceIds: [NO_RESOURCE],
        excludedServiceIds: sortedIds(SERVICE_C),
      },
      logs: null,
    },
  };

  test.each(
    PRINCIPALS.flatMap(
      (
        principalName: PrincipalName,
      ): Array<[PrincipalName, string, ObjectID, ExpectedHealthRead]> => {
        return [
          [principalName, "service A", SERVICE_A, READ_OF_A[principalName]],
          [principalName, "service C", SERVICE_C, READ_OF_C[principalName]],
        ];
      },
    ),
  )(
    "a %s reader asking about %s reads only what they may",
    async (
      principalName: PrincipalName,
      _serviceName: string,
      serviceId: ObjectID,
      expected: ExpectedHealthRead,
    ) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const read: Spy = spyOn(TraceHealthService, "getReport");
      read.mockResolvedValue({
        startTime: "2026-10-27T10:00:00.000Z",
        endTime: "2026-10-27T11:00:00.000Z",
        samplePercent: 100,
        spanCount: 0,
        traceCount: 0,
        orphanSpanShare: null,
        singleSpanTraceShare: null,
        logCount: 0,
        logsLinkedShare: null,
        hints: [],
      });

      const result: CallResult = await callRoute({
        uri: "/telemetry/traces/health",
        principal: currentPrincipal,
        body: { serviceId: serviceId.toString() },
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();
      expect(read.mock.calls.length).toBe(1);

      const request: TraceHealthRequest = read.mock
        .calls[0]![0] as TraceHealthRequest;

      expect(filterOf(request.spanFilter)).toEqual(expected.spans);
      expect(
        request.logFilter === null ? null : filterOf(request.logFilter),
      ).toEqual(expected.logs);
    },
  );
});

/*
 * A new /telemetry/* route has to join one of the suites that pin its
 * scope, and has to read through the shared scope (TelemetryReadAccess, or
 * the session replay helpers built on it). Both are checked here, so a read
 * that skips the scope fails CI.
 */
/*
 * The AI conversation routes read the request body themselves; these pin
 * what reaches the read: filters trimmed and bounded, the window, and the
 * refusals that must answer before anything is read.
 */
describe("the AI / LLM monitor preview route", () => {
  const STATS: string = "/telemetry/llm/answer-stats";

  test.each(PRINCIPALS)(
    "a %s reader asking for apps by id keeps only those they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const read: Spy = spyOn(LlmConversationService, "countAnswers");
      read.mockResolvedValue({ answerCount: 0, badAnswerCount: 0 });

      await callRoute({
        uri: STATS,
        principal: currentPrincipal,
        body: {
          telemetryServiceIds: [SERVICE_A.toString(), SERVICE_C.toString()],
        },
      });

      expect(read.mock.calls.length).toBe(1);
      expect(filterOf(read.mock.calls[0]![0])).toEqual(
        EXPECTED_WHEN_ASKING_FOR_A_AND_C[principalName],
      );
    },
  );

  test("the step's settings reach the count as the monitor's check reads them", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "countAnswers");
    read.mockResolvedValue({ answerCount: 40, badAnswerCount: 3 });

    const result: CallResult = await callRoute({
      uri: STATS,
      principal: currentPrincipal,
      body: {
        issues: [LlmAnswerIssue.Refused, "bogus", LlmAnswerIssue.CutOff],
        slowAnswerSeconds: 30,
        model: "  gpt-4o  ",
        lastXSecondsOfCalls: 3600,
      },
    });

    const request: Record<string, unknown> = read.mock.calls[0]![0] as Record<
      string,
      unknown
    >;

    expect(request["projectId"]).toEqual(PROJECT_ID);
    expect(request["issues"]).toEqual([
      LlmAnswerIssue.Refused,
      LlmAnswerIssue.CutOff,
    ]);
    expect(request["slowAnswerMs"]).toBe(30_000);
    expect(request["model"]).toBe("gpt-4o");
    expect(
      (request["endTime"] as Date).getTime() -
        (request["startTime"] as Date).getTime(),
    ).toBe(3600 * 1000);

    expect(result.errorResponse).toBeUndefined();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2],
    ).toMatchObject({
      answerCount: 40,
      badAnswerCount: 3,
      badAnswerPercent: 7.5,
    });
  });

  test("an empty step reads every problem over the default window", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "countAnswers");
    read.mockResolvedValue({ answerCount: 0, badAnswerCount: 0 });

    const result: CallResult = await callRoute({
      uri: STATS,
      principal: currentPrincipal,
      body: {},
    });

    const request: Record<string, unknown> = read.mock.calls[0]![0] as Record<
      string,
      unknown
    >;

    expect(request["issues"]).toEqual([
      LlmAnswerIssue.Failed,
      LlmAnswerIssue.Refused,
      LlmAnswerIssue.CutOff,
      LlmAnswerIssue.Empty,
      LlmAnswerIssue.Flagged,
    ]);
    expect(request["slowAnswerMs"]).toBeNull();
    expect(request["model"]).toBeUndefined();
    expect(
      (request["endTime"] as Date).getTime() -
        (request["startTime"] as Date).getTime(),
    ).toBe(LLM_MONITOR_DEFAULT_WINDOW_SECONDS * 1000);

    // No answers is 0%, not a division by zero.
    expect(result.errorResponse).toBeUndefined();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2],
    ).toMatchObject({
      answerCount: 0,
      badAnswerCount: 0,
      badAnswerPercent: 0,
    });
  });
});

describe("the AI / LLM conversation routes", () => {
  const LIST: string = "/telemetry/llm/conversations";
  const DETAIL: string = "/telemetry/llm/conversation";

  function firstRequest(read: Spy): Record<string, unknown> {
    return read.mock.calls[0]![0] as Record<string, unknown>;
  }

  test("the list passes its filters through, trimmed and bounded", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "listConversations");
    read.mockResolvedValue({
      summary: null,
      conversations: [],
      hasMore: false,
    });

    await callRoute({
      uri: LIST,
      principal: currentPrincipal,
      body: {
        ...LAST_HOUR,
        model: "  gpt-4o  ",
        person: "ada@",
        search: "x".repeat(500),
        issue: LlmAnswerIssue.Refused,
        sort: LlmConversationSort.MostExpensive,
        limit: 100000,
        skip: -20,
        includeSummary: true,
      },
    });

    const request: Record<string, unknown> = firstRequest(read);

    expect(request["projectId"]).toEqual(PROJECT_ID);
    expect(request["model"]).toBe("gpt-4o");
    expect(request["person"]).toBe("ada@");
    expect((request["search"] as string).length).toBe(200);
    expect(request["issue"]).toBe(LlmAnswerIssue.Refused);
    expect(request["sort"]).toBe(LlmConversationSort.MostExpensive);
    expect(request["limit"]).toBe(LLM_CONVERSATION_MAX_PAGE_SIZE);
    expect(request["skip"]).toBe(0);
    expect(request["includeSummary"]).toBe(true);
  });

  test("unknown or blank filters read as none, and the summary only when asked", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "listConversations");
    read.mockResolvedValue({
      summary: null,
      conversations: [],
      hasMore: false,
    });

    await callRoute({
      uri: LIST,
      principal: currentPrincipal,
      body: {
        model: "   ",
        issue: "bogus",
        sort: "by-vibes",
        includeSummary: "yes",
      },
    });

    const request: Record<string, unknown> = firstRequest(read);

    expect(request["model"]).toBeUndefined();
    expect(request["issue"]).toBeUndefined();
    expect(request["sort"]).toBe(LlmConversationSort.Newest);
    expect(request["includeSummary"]).toBe(false);
    expect(request["limit"]).toBe(25);
  });

  test("without dates the list reads the last seven days", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "listConversations");
    read.mockResolvedValue({
      summary: null,
      conversations: [],
      hasMore: false,
    });

    await callRoute({ uri: LIST, principal: currentPrincipal, body: {} });

    const request: Record<string, unknown> = firstRequest(read);
    const windowMs: number =
      (request["endTime"] as Date).getTime() -
      (request["startTime"] as Date).getTime();

    expect(windowMs).toBe(7 * 24 * 60 * 60 * 1000);
  });

  test("a window that ends before it starts is refused before anything is read", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "listConversations");

    const result: CallResult = await callRoute({
      uri: LIST,
      principal: currentPrincipal,
      body: {
        startTime: new Date().toISOString(),
        endTime: new Date(Date.now() - 60_000).toISOString(),
      },
    });

    expect(read.mock.calls.length).toBe(0);
    expect(result.errorResponse).toBeInstanceOf(BadDataException);
  });

  test.each([
    [undefined],
    [""],
    ["x:nope"],
    ["t:not-a-trace-id"],
    ["c:"],
    [42],
  ])(
    "a conversation view of %p is refused before anything is read",
    async (key: unknown) => {
      currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
      const read: Spy = spyOn(LlmConversationService, "getConversation");

      const result: CallResult = await callRoute({
        uri: DETAIL,
        principal: currentPrincipal,
        body: { key: key as string },
      });

      expect(read.mock.calls.length).toBe(0);
      expect(result.errorResponse).toBeInstanceOf(BadDataException);
    },
  );

  test("a conversation view reads a padded window around its time hint", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "getConversation");
    read.mockResolvedValue({ transcript: { steps: [] } });

    const hintStart: Date = new Date(Date.now() - 3 * 60 * 60 * 1000);
    const hintEnd: Date = new Date(Date.now() - 2 * 60 * 60 * 1000);

    await callRoute({
      uri: DETAIL,
      principal: currentPrincipal,
      body: {
        key: "t:0AF7651916CD43DD8448EB211C80319C",
        startTime: hintStart.toISOString(),
        endTime: hintEnd.toISOString(),
      },
    });

    const request: Record<string, unknown> = firstRequest(read);

    // Trace ids are read case-insensitively.
    expect(request["key"]).toEqual({
      kind: LlmConversationKeyKind.Request,
      value: "0af7651916cd43dd8448eb211c80319c",
    });
    expect((request["startTime"] as Date).getTime()).toBe(
      hintStart.getTime() - LLM_CONVERSATION_HINT_PADDING_MS,
    );
    expect((request["endTime"] as Date).getTime()).toBe(
      hintEnd.getTime() + LLM_CONVERSATION_HINT_PADDING_MS,
    );
  });

  test("without a hint a conversation view reads the last 30 days", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmConversationService, "getConversation");
    read.mockResolvedValue({ transcript: { steps: [] } });

    await callRoute({
      uri: DETAIL,
      principal: currentPrincipal,
      body: { key: "c:checkout-chat-77" },
    });

    const request: Record<string, unknown> = firstRequest(read);
    const windowMs: number =
      (request["endTime"] as Date).getTime() -
      (request["startTime"] as Date).getTime();

    expect(windowMs).toBe(LLM_CONVERSATION_DEFAULT_LOOKBACK_MS);
    expect(request["key"]).toEqual({
      kind: LlmConversationKeyKind.Conversation,
      value: "checkout-chat-77",
    });
  });
});

/*
 * A conversation's prompts and answers an app sent as GenAI log events, and
 * the list titles read from them, are LOGS: both conversation routes hand
 * the reads the caller's log scope - what they may read on the Logs page -
 * apart from the trace scope the calls themselves are read in, and none
 * when they may read no app's logs.
 */
describe("the AI / LLM conversation routes read log events in the caller's log scope", () => {
  const LIST: string = "/telemetry/llm/conversations";
  const DETAIL: string = "/telemetry/llm/conversation";

  interface LogScopes {
    list: TelemetryReadScope | null;
    detail: TelemetryReadScope | null;
  }

  function principalWith(permissions: Array<UserPermission>): Principal {
    const permissionMap: JSONObject = {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: permissions,
      },
    } as unknown as JSONObject;

    return {
      request: {
        userType: UserType.User,
        tenantId: PROJECT_ID,
        userTenantAccessPermission: permissionMap,
        userAuthorization: { userId: USER_ID },
      } as unknown as JSONObject,
      props: {
        tenantId: PROJECT_ID,
        userId: USER_ID,
        userType: UserType.User,
        userTeamIds: [TEAM_ID],
        userTenantAccessPermission: permissionMap as never,
      },
    };
  }

  async function logScopesOf(principal: Principal): Promise<LogScopes> {
    currentPrincipal = principal;
    const list: Spy = spyOn(LlmConversationService, "listConversations");
    list.mockResolvedValue({
      summary: null,
      conversations: [],
      hasMore: false,
    });
    const detail: Spy = spyOn(LlmConversationService, "getConversation");
    detail.mockResolvedValue({ transcript: { steps: [] } });

    const listed: CallResult = await callRoute({
      uri: LIST,
      principal: principal,
      body: {},
    });
    const opened: CallResult = await callRoute({
      uri: DETAIL,
      principal: principal,
      body: { key: "c:conv-1" },
    });

    expect(listed.thrownToNext).toBeUndefined();
    expect(listed.errorResponse).toBeUndefined();
    expect(opened.thrownToNext).toBeUndefined();
    expect(opened.errorResponse).toBeUndefined();

    return {
      list: (list.mock.calls[0]![0] as { logScope: TelemetryReadScope | null })
        .logScope,
      detail: (
        detail.mock.calls[0]![0] as { logScope: TelemetryReadScope | null }
      ).logScope,
    };
  }

  test.each(PRINCIPALS)(
    "a %s reader's log events keep exactly the services whose logs they may read",
    async (principalName: PrincipalName) => {
      const scopes: LogScopes = await logScopesOf(
        principalFor(principalName, Permission.ProjectMember),
      );

      for (const scope of [scopes.list, scopes.detail]) {
        expect(scope).not.toBeNull();
        expect(
          filterOf(TelemetryReadScopeUtil.toServiceFilter(scope!)),
        ).toEqual(EXPECTED[principalName]);
      }
    },
  );

  test("a reader of traces who may not read logs: no log scope, and the calls are still read", async () => {
    const scopes: LogScopes = await logScopesOf(
      principalWith([
        row(Permission.ReadTelemetryServiceTraces, {
          scope: PermissionScope.All,
        }),
      ]),
    );

    expect(scopes.list).toBeNull();
    expect(scopes.detail).toBeNull();
  });

  test("traces of every app, logs of label A's: the log scope is label A's apps", async () => {
    const scopes: LogScopes = await logScopesOf(
      principalWith([
        row(Permission.ReadTelemetryServiceTraces, {
          scope: PermissionScope.All,
        }),
        row(Permission.ReadTelemetryServiceLog, {
          scope: PermissionScope.Labels,
          labelIds: [LABEL_A],
        }),
      ]),
    );

    for (const scope of [scopes.list, scopes.detail]) {
      expect(TelemetryReadScopeUtil.getReadableIds(scope!)).toEqual([
        SERVICE_A.toString().toLowerCase(),
      ]);
      expect(TelemetryReadScopeUtil.isReadable(scope!, SERVICE_C)).toBe(false);
    }
  });

  test("logs granted for a label no app carries: no log scope", async () => {
    const scopes: LogScopes = await logScopesOf(
      principalWith([
        row(Permission.ReadTelemetryServiceTraces, {
          scope: PermissionScope.All,
        }),
        row(Permission.ReadTelemetryServiceLog, {
          scope: PermissionScope.Labels,
          labelIds: [ObjectID.generate()],
        }),
      ]),
    );

    expect(scopes.list).toBeNull();
    expect(scopes.detail).toBeNull();
  });
});

describe("every /telemetry/* route", () => {
  // Routes whose scope cases live outside ROUTE_CASES, and where.
  const TESTED_ON_THEIR_OWN: Record<string, string> = {
    "/telemetry/logs/context": "this file: the lines around one log",
    "/telemetry/profiles/:profileId/pprof": "this file: one profile's download",
    "/telemetry/profiles/monitor-preview":
      "this file: a Profiles monitor's preview reads its own profile query",
    "/telemetry/logs/monitor-preview":
      "this file: a Logs monitor's rule preview counts its own log query",
    "/telemetry/traces/monitor-preview":
      "this file: a Traces monitor's rule preview counts its own span query",
    "/telemetry/exceptions/monitor-preview":
      "this file: an Exceptions monitor's rule preview counts its own query",
    "/telemetry/exceptions/monitor-preview/list":
      "this file: the list under an Exceptions monitor form's Matching exceptions",
    "/telemetry/profiles/get-attributes":
      "this file: profiles have no attributes to scope",
    "/telemetry/profiles/service-hot-spots":
      "this file: the hot spots of the services asked for, only those the caller may read",
    "/telemetry/exceptions/resolve-stack-trace":
      "this file: frames of a service the caller may not read",
    "/telemetry/traces/health":
      "this file: one service's spans, and its logs only when the caller may read them",
    "/telemetry/logs/hashed-address-search":
      "TelemetryHashedAddressSearchRoutes.test.ts: reads the project's scrub rules, never a record; a caller who may read no log hears of no address",
    "/telemetry/traces/hashed-address-search":
      "TelemetryHashedAddressSearchRoutes.test.ts: reads the project's scrub rules, never a record; a caller who may read no span hears of no address",
    "/telemetry/exceptions/hashed-address-search":
      "TelemetryHashedAddressSearchRoutes.test.ts: reads the project's scrub rules, never a record; a caller who may read no exception hears of no address",
  };

  // Session replay routes: SessionReplayAPI.test.ts pins their scope.
  const SESSION_REPLAY_PREFIX: string = "/telemetry/rum/session-replay/";
  // Product analytics routes: RumProductAnalyticsAPI.test.ts pins their scope.
  const PRODUCT_ANALYTICS_PREFIX: string = "/telemetry/rum/product-analytics/";

  test("is in the scope matrix or has scope cases of its own", () => {
    const telemetryRoutes: Array<string> = recordedRoutes
      .map((route: RecordedRoute): string => {
        return route.uri;
      })
      .filter((uri: string): boolean => {
        return uri.startsWith("/telemetry/");
      });

    expect(telemetryRoutes.length).toBeGreaterThan(40);

    const inMatrix: Set<string> = new Set(
      ROUTE_CASES.map((routeCase: RouteCase): string => {
        return routeCase.uri;
      }),
    );

    const uncovered: Array<string> = telemetryRoutes.filter(
      (uri: string): boolean => {
        return (
          !inMatrix.has(uri) &&
          !TESTED_ON_THEIR_OWN[uri] &&
          !uri.startsWith(SESSION_REPLAY_PREFIX) &&
          !uri.startsWith(PRODUCT_ANALYTICS_PREFIX)
        );
      },
    );

    expect(uncovered).toEqual([]);
  });

  /*
   * The helpers a route may read its scope through. Each must itself reach
   * TelemetryReadAccess (checked below), so a route that calls one of them
   * reads only what the caller may read.
   */
  const SCOPE_HELPERS: Array<string> = [
    "getAttributes",
    "getAttributeValues",
    "scopeErrorPatternFilters",
    "getProfileServiceFilter",
    "getSessionReplayScope",
    "isApplicationInSessionReplayScope",
    "isApplicationInSessionReplayScopeById",
    "assertSessionReplayApplicationAccess",
    "canReadSessionReplayListMetadata",
    "canReadIdentifiedUserLabel",
    "resolveAccessibleRumApplicationIds",
    "resolveAuthorizedSession",
    "readProductAnalyticsRequest",
    "answerHashedAddressSearch",
  ];

  function telemetryApiSource(): string {
    return fs.readFileSync(
      path.join(__dirname, "../../../Server/API/TelemetryAPI.ts"),
      "utf8",
    );
  }

  /*
   * The text of `name`'s definition: up to the line that closes it, a
   * lone `}` or `};` at column 0 (a parameter type closing at column 0,
   * `}): Promise<...> => {`, does not end it).
   */
  function helperSource(source: string, name: string): string {
    const match: RegExpExecArray | null = new RegExp(
      `\\n(?:const ${name}\\b[^=]*=|async function ${name}\\(|function ${name}\\()`,
    ).exec(source);

    if (!match) {
      throw new Error(`No definition of ${name} in TelemetryAPI.ts`);
    }

    const closing: RegExp = /\n\};?\n/g;
    closing.lastIndex = match.index + 1;
    const end: RegExpExecArray | null = closing.exec(source);
    return source.slice(match.index, end ? end.index : undefined);
  }

  function callsScope(text: string, helpers: Array<string>): boolean {
    if (text.includes("TelemetryReadAccess.")) {
      return true;
    }

    return helpers.some((helper: string): boolean => {
      return new RegExp(`\\b${helper}\\(`).test(text);
    });
  }

  test("every scope helper reaches TelemetryReadAccess", () => {
    const source: string = telemetryApiSource();

    // A helper counts once it calls TelemetryReadAccess or a helper that does.
    const reaching: Array<string> = [];
    let grew: boolean = true;

    while (grew) {
      grew = false;
      for (const helper of SCOPE_HELPERS) {
        if (reaching.includes(helper)) {
          continue;
        }
        if (callsScope(helperSource(source, helper), reaching)) {
          reaching.push(helper);
          grew = true;
        }
      }
    }

    expect([...reaching].sort()).toEqual([...SCOPE_HELPERS].sort());
  });

  /*
   * /telemetry/* routes registered outside TelemetryAPI.ts. Each one that
   * reads telemetry asks TelemetryReadAccess itself; one that reads no
   * telemetry row is named here with what it reads instead.
   */
  const READ_NO_TELEMETRY: Record<string, string> = {
    "App/FeatureSet/BaseAPI/API/ServiceOperationalStatus.ts":
      "the active incidents and alerts of services, read through the model layer with the caller's props",
  };

  function serverSourceFiles(directory: string): Array<string> {
    const files: Array<string> = [];

    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const entryPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        if (
          ["node_modules", "build", "dist", "src", "Tests"].includes(entry.name)
        ) {
          continue;
        }
        files.push(...serverSourceFiles(entryPath));
      } else if (entry.name.endsWith(".ts")) {
        files.push(entryPath);
      }
    }

    return files;
  }

  test("registered outside TelemetryAPI.ts read through TelemetryReadAccess too", () => {
    const packagesRoot: string = path.join(__dirname, "../../../..");
    const routePattern: RegExp =
      /\.(?:get|post|put|delete)\(\s*"(\/telemetry\/[^"]+)"/g;

    const found: Array<string> = [];
    const unscoped: Array<string> = [];

    for (const file of [
      ...serverSourceFiles(path.join(packagesRoot, "Common/Server")),
      ...serverSourceFiles(path.join(packagesRoot, "App/FeatureSet")),
    ]) {
      const relative: string = path
        .relative(packagesRoot, file)
        .split(path.sep)
        .join("/");

      if (relative === "Common/Server/API/TelemetryAPI.ts") {
        continue;
      }

      const source: string = fs.readFileSync(file, "utf8");

      if (!routePattern.test(source)) {
        routePattern.lastIndex = 0;
        continue;
      }
      routePattern.lastIndex = 0;

      found.push(relative);

      if (
        !source.includes("TelemetryReadAccess.") &&
        !READ_NO_TELEMETRY[relative]
      ) {
        unscoped.push(relative);
      }
    }

    expect(found).toContain(
      "App/FeatureSet/BaseAPI/API/ServiceDependencyTimeseries.ts",
    );
    expect(unscoped).toEqual([]);
    // Every file named as reading no telemetry still registers a route.
    for (const named of Object.keys(READ_NO_TELEMETRY)) {
      expect(found).toContain(named);
    }
  });

  test("reads through TelemetryReadAccess or a helper that does", () => {
    const source: string = telemetryApiSource();
    const routePattern: RegExp =
      /\nrouter\.(?:get|post|put|delete)\(\s*"(\/telemetry\/[^"]+)"/g;

    const unscoped: Array<string> = [];
    let found: number = 0;
    let match: RegExpExecArray | null = routePattern.exec(source);

    while (match) {
      found++;
      // The route's own call: up to the `);` that closes router.post(.
      const end: number = source.indexOf("\n);\n", match.index);
      const routeSource: string = source.slice(match.index, end);

      if (!callsScope(routeSource, SCOPE_HELPERS)) {
        unscoped.push(match[1]!);
      }

      match = routePattern.exec(source);
    }

    expect(found).toBeGreaterThan(40);
    expect(unscoped).toEqual([]);
  });
});

/*
 * The setup check reads three signals: the AI calls (spans) take the route's
 * own scope - the matrix above - and its GenAI metrics and GenAI log events
 * take the metric and log models' scopes, which for these readers are the
 * same services. A caller who may not read a signal gets that part left out
 * (null), never read unscoped.
 */
describe("the AI / LLM setup check reads each signal in the caller's scope", () => {
  const CHECK: string = "/telemetry/llm/setup-check";

  test.each(PRINCIPALS)(
    "a %s reader's metric and log parts keep exactly the services they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const read: Spy = spyOn(LlmSetupCheckReader, "read");
      read.mockResolvedValue({
        checkedAt: "",
        apps: null,
        metrics: null,
        connections: null,
      });

      const result: CallResult = await callRoute({
        uri: CHECK,
        principal: currentPrincipal,
        body: {},
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();

      const query: LlmSetupCheckQuery = read.mock
        .calls[0]![0] as LlmSetupCheckQuery;

      expect(filterOf(query.metricFilter)).toEqual(EXPECTED[principalName]);
      expect(filterOf(query.logFilter)).toEqual(EXPECTED[principalName]);
      // The connections are read with the caller's own permissions.
      expect(query.props).toBeDefined();
    },
  );

  test("the asked window is passed on; a check without one has none", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmSetupCheckReader, "read");
    read.mockResolvedValue({
      checkedAt: "",
      apps: null,
      metrics: null,
      connections: null,
    });

    await callRoute({
      uri: CHECK,
      principal: currentPrincipal,
      body: {
        startTime: "2026-10-28T00:00:00.000Z",
        endTime: "2026-11-04T00:00:00.000Z",
      },
    });
    await callRoute({ uri: CHECK, principal: currentPrincipal, body: {} });

    const withWindow: LlmSetupCheckQuery = read.mock
      .calls[0]![0] as LlmSetupCheckQuery;
    const withoutWindow: LlmSetupCheckQuery = read.mock
      .calls[1]![0] as LlmSetupCheckQuery;

    expect(withWindow.windowStart?.toISOString()).toBe(
      "2026-10-28T00:00:00.000Z",
    );
    expect(withWindow.windowEnd?.toISOString()).toBe(
      "2026-11-04T00:00:00.000Z",
    );
    expect(withoutWindow.windowStart).toBeUndefined();
    expect(withoutWindow.windowEnd).toBeUndefined();
  });

  test("a window that ends before it starts is refused", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmSetupCheckReader, "read");

    const result: CallResult = await callRoute({
      uri: CHECK,
      principal: currentPrincipal,
      body: {
        startTime: "2026-11-04T00:00:00.000Z",
        endTime: "2026-10-28T00:00:00.000Z",
      },
    });

    expect(result.errorResponse).toBeDefined();
    expect(read).not.toHaveBeenCalled();
  });
});

/*
 * The Usage tab's read counts the AI calls (spans: the matrix above) and
 * the usage metrics, which take the metric model's scope - for these
 * readers the same services. A caller who may not read metrics gets the
 * AI calls alone (metricFilter null, and the answer says the metrics were
 * left out), never metrics read unscoped.
 */
describe("the AI / LLM usage route", () => {
  const USAGE: string = "/telemetry/llm/usage";

  function stubRead(): Spy {
    const read: Spy = spyOn(LlmUsageReader, "read");
    read.mockResolvedValue(emptyLlmUsageResponse());
    return read;
  }

  function queryOf(read: Spy): LlmUsageReadQuery {
    return read.mock.calls[0]![0] as LlmUsageReadQuery;
  }

  test.each(PRINCIPALS)(
    "a %s reader's usage metrics keep exactly the services they may read",
    async (principalName: PrincipalName) => {
      currentPrincipal = principalFor(principalName, Permission.ProjectMember);
      const read: Spy = stubRead();

      const result: CallResult = await callRoute({
        uri: USAGE,
        principal: currentPrincipal,
        body: {},
      });

      expect(result.thrownToNext).toBeUndefined();
      expect(result.errorResponse).toBeUndefined();
      expect(filterOf(queryOf(read).metricFilter)).toEqual(
        EXPECTED[principalName],
      );
      expect(queryOf(read).metricFilter).not.toBeNull();
    },
  );

  test("a caller who may not read metrics reads the AI calls alone", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubRead();
    const getServiceFilter: typeof TelemetryReadAccess.getServiceFilter =
      TelemetryReadAccess.getServiceFilter.bind(TelemetryReadAccess);

    spyOn(TelemetryReadAccess, "getServiceFilter").mockImplementation(
      async (
        data: Parameters<typeof TelemetryReadAccess.getServiceFilter>[0],
      ) => {
        if (data.modelType === Metric) {
          throw new NotAuthorizedException("You may not read metrics.");
        }

        return await getServiceFilter(data);
      },
    );

    const result: CallResult = await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: {},
    });

    expect(result.thrownToNext).toBeUndefined();
    expect(result.errorResponse).toBeUndefined();
    expect(queryOf(read).metricFilter).toBeNull();
    expect(filterOf(queryOf(read))).toEqual(EXPECTED["project-wide"]);
  });

  test("a metrics scope that could not be looked up fails the read, never reads as the role", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubRead();
    const getServiceFilter: typeof TelemetryReadAccess.getServiceFilter =
      TelemetryReadAccess.getServiceFilter.bind(TelemetryReadAccess);
    const lookupFailed: Error = new Error("connection reset");

    spyOn(TelemetryReadAccess, "getServiceFilter").mockImplementation(
      async (
        data: Parameters<typeof TelemetryReadAccess.getServiceFilter>[0],
      ) => {
        if (data.modelType === Metric) {
          throw lookupFailed;
        }

        return await getServiceFilter(data);
      },
    );

    const result: CallResult = await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: {},
    });

    expect(result.thrownToNext).toBe(lookupFailed);
    expect(read.mock.calls).toHaveLength(0);
  });

  test("reads the asked range and dimension", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubRead();

    await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: {
        startTime: "2026-10-28T00:00:00.000Z",
        endTime: "2026-11-04T00:00:00.000Z",
        dimension: "service",
      },
    });

    expect(queryOf(read).startTime.toISOString()).toBe(
      "2026-10-28T00:00:00.000Z",
    );
    expect(queryOf(read).endTime.toISOString()).toBe(
      "2026-11-04T00:00:00.000Z",
    );
    expect(queryOf(read).dimension).toBe("service");
    // A person's read is never a budget's: no budget scope.
    expect(queryOf(read).serviceId).toBeUndefined();
    expect(queryOf(read).llmSystem).toBeUndefined();
    expect(queryOf(read).llmModel).toBeUndefined();
  });

  test("a dimension it does not know reads totals", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubRead();

    await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: { dimension: "everything" },
    });

    expect(queryOf(read).dimension).toBe("none");
  });

  test("no range reads the past week", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubRead();

    await callRoute({ uri: USAGE, principal: currentPrincipal, body: {} });

    expect(
      Math.round(
        (queryOf(read).endTime.getTime() - queryOf(read).startTime.getTime()) /
          86400000,
      ),
    ).toBe(7);
  });

  test("a range that ends before it starts is refused", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = stubRead();

    const result: CallResult = await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: {
        startTime: "2026-11-04T00:00:00.000Z",
        endTime: "2026-10-28T00:00:00.000Z",
      },
    });

    expect(result.errorResponse).toBeDefined();
    expect(read.mock.calls).toHaveLength(0);
  });

  test("answers what the read answered", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmUsageReader, "read");
    read.mockResolvedValue({
      ...emptyLlmUsageResponse(),
      metricsLeftOut: true,
    });

    await callRoute({ uri: USAGE, principal: currentPrincipal, body: {} });

    const body: JSONObject = (
      Response.sendJsonObjectResponse as unknown as jest.Mock
    ).mock.calls[0]![2] as JSONObject;

    expect(body["metricsLeftOut"]).toBe(true);
  });
});

describe("the AI / LLM metric usage route", () => {
  const USAGE: string = "/telemetry/llm/metric-usage";

  test("reads the asked range and dimension", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmMetricUsageReader, "read");
    read.mockResolvedValue({ totals: {}, groups: [], truncated: false });

    await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: {
        startTime: "2026-10-28T00:00:00.000Z",
        endTime: "2026-11-04T00:00:00.000Z",
        dimension: "team",
      },
    });

    const query: { startTime: Date; endTime: Date; dimension: string } = read
      .mock.calls[0]![0] as {
      startTime: Date;
      endTime: Date;
      dimension: string;
    };

    expect(query.startTime.toISOString()).toBe("2026-10-28T00:00:00.000Z");
    expect(query.endTime.toISOString()).toBe("2026-11-04T00:00:00.000Z");
    expect(query.dimension).toBe("team");
  });

  test("a dimension it does not know reads totals", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmMetricUsageReader, "read");
    read.mockResolvedValue({ totals: {}, groups: [], truncated: false });

    await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: { dimension: "everything" },
    });

    expect((read.mock.calls[0]![0] as { dimension: string }).dimension).toBe(
      "none",
    );
  });

  test("no range reads the past week", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmMetricUsageReader, "read");
    read.mockResolvedValue({ totals: {}, groups: [], truncated: false });

    await callRoute({ uri: USAGE, principal: currentPrincipal, body: {} });

    const query: { startTime: Date; endTime: Date } = read.mock
      .calls[0]![0] as { startTime: Date; endTime: Date };

    expect(
      Math.round(
        (query.endTime.getTime() - query.startTime.getTime()) / 86400000,
      ),
    ).toBe(7);
  });

  test("a range that ends before it starts is refused", async () => {
    currentPrincipal = principalFor("project-wide", Permission.ProjectMember);
    const read: Spy = spyOn(LlmMetricUsageReader, "read");

    const result: CallResult = await callRoute({
      uri: USAGE,
      principal: currentPrincipal,
      body: {
        startTime: "2026-11-04T00:00:00.000Z",
        endTime: "2026-10-28T00:00:00.000Z",
      },
    });

    expect(result.errorResponse).toBeDefined();
    expect(read).not.toHaveBeenCalled();
  });
});
