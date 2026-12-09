import UserMiddleware from "../Middleware/UserAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  RequestHandler,
  getClientIp,
} from "../Utils/Express";
import Response from "../Utils/Response";
import logger from "../Utils/Logger";
import BadDataException from "../../Types/Exception/BadDataException";
import Timezone from "../../Types/Timezone";
import TelemetryHistogramBuckets from "../Utils/Telemetry/TelemetryHistogramBuckets";
import SnappedWindowCache, {
  SnappedWindowBucket,
} from "../Utils/Telemetry/SnappedWindowCache";
import MetricService from "../Services/MetricService";
import CommonAPI from "./CommonAPI";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import TelemetryType from "../../Types/Telemetry/TelemetryType";
import { parseExceptionSpanScope } from "../../Types/Telemetry/ExceptionSpanScope";
import ServiceType from "../../Types/Telemetry/ServiceType";
import TelemetryAttributeService from "../Services/TelemetryAttributeService";
import {
  DashboardResourceScope,
  isDashboardResourceScope,
} from "../../Types/Dashboard/DashboardResourceScope";
import TelemetrySourceMapService from "../Services/TelemetrySourceMapService";
import SourceMapResolver, {
  MAX_FRAMES_PER_RESOLVE_REQUEST,
} from "../Utils/Telemetry/SourceMapResolver";
import {
  MinifiedStackFrame,
  ResolveStackTraceResult,
} from "../../Types/Telemetry/SourceMap";
import LogAggregationService, {
  ExportLogsRequest,
  HistogramBucket,
  HistogramRequest,
  FacetValue,
  FacetRequest,
  ResourceFacetsRequest as LogResourceFacetsRequest,
  LogAttributeFilters,
  AnalyticsRequest,
  AnalyticsChartType,
  AnalyticsAggregation,
  ANALYTICS_AGGREGATIONS,
  AnalyticsTimeseriesRow,
  AnalyticsTopItem,
  AnalyticsTableRow,
  ErrorPatternDetail,
  ErrorPatternFilters,
  ErrorPatternTimelineRequest,
  TopErrorPattern,
  TopErrorPatternsRequest,
} from "../Services/LogAggregationService";
import { isNumericLogAnalyticsAggregation } from "../../Types/Log/LogAnalyticsAggregation";
import TraceAggregationService, {
  HistogramBucket as TraceHistogramBucket,
  HistogramRequest as TraceHistogramRequest,
  FacetValue as TraceFacetValue,
  MultiFacetRequest as TraceMultiFacetRequest,
  TraceFilters,
  TraceAnalyticsChartType,
  TraceAnalyticsRequest,
  TraceAnalyticsTimeseriesRow,
  TraceAnalyticsTopItem,
  TraceAnalyticsTableRow,
  TraceAnalyticsTableSort,
  parseTraceAnalyticsTableSort,
  SessionCountResult as TraceSessionCountResult,
} from "../Services/TraceAggregationService";
import TraceHealthService from "../Services/TraceHealthService";
import {
  TraceHealthWindow,
  readTraceHealthServiceId,
  resolveTraceHealthWindow,
} from "../Utils/Telemetry/TraceHealth";
import { TraceHealthReport } from "../../Types/Telemetry/TraceHealth";
import ExceptionAggregationService, {
  HistogramBucket as ExceptionHistogramBucket,
  HistogramRequest as ExceptionHistogramRequest,
  FacetValue as ExceptionFacetValue,
  FacetRequest as ExceptionFacetRequest,
  ResourceFacetsRequest as ExceptionResourceFacetsRequest,
  SessionCountResult as ExceptionSessionCountResult,
} from "../Services/ExceptionAggregationService";
import { getMetricReadPermissions } from "../Utils/Telemetry/MetricReadPermissions";
import MetricAggregationService, {
  FacetValue as MetricFacetValue,
  FacetRequest as MetricFacetRequest,
  MetricAttributeFilters,
  MetricForTraceItem,
} from "../Services/MetricAggregationService";
import ProfileAggregationService, {
  FlamegraphRequest,
  FlamegraphResult,
  FunctionListRequest,
  FunctionListResult,
  FunctionFocusRequest,
  FunctionFocusResult,
  BreakdownRequest,
  BreakdownResult,
  DiffFlamegraphRequest,
  DiffFlamegraphNode,
  ServiceActivityRequest,
  ServiceActivityItem,
  TracePresenceResult,
  FunctionComparisonRequest,
  FunctionComparisonResult,
  ServiceHotSpotsItem,
  ProfileSampleTime,
} from "../Services/ProfileAggregationService";
import { PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES } from "../../Types/Telemetry/ProfileServiceHotSpotsApi";
import { ProfileTypeActivity } from "../../Utils/Profiles/ProfileTypes";
import MonitorStepProfileMonitor, {
  MonitorStepProfileMonitorUtil,
} from "../../Types/Monitor/MonitorStepProfileMonitor";
import { ProfileFunctionShareReading } from "../../Types/Monitor/ProfileMonitor/ProfileMonitorResponse";
import ProfileMonitorShare from "../Utils/Profile/ProfileMonitorShare";
import Query from "../../Types/BaseDatabase/Query";
import PositiveNumber from "../../Types/PositiveNumber";
import {
  DEFAULT_LIMIT,
  LIMIT_PER_PROJECT,
} from "../../Types/Database/LimitMax";
import JSONFunctions from "../../Types/JSONFunctions";
import AnalyticsSelect from "../Types/AnalyticsDatabase/Select";
import AnalyticsSort from "../Types/AnalyticsDatabase/Sort";
import PprofEncoder, {
  PprofProfile,
  PprofSample,
} from "../Utils/Profile/PprofEncoder";
import Profile from "../../Models/AnalyticsModels/Profile";
import Log from "../../Models/AnalyticsModels/Log";
import Span, { SpanStatus } from "../../Models/AnalyticsModels/Span";
import LogSeverity from "../../Types/Log/LogSeverity";
import MonitorStepLogMonitor, {
  MonitorStepLogMonitorUtil,
} from "../../Types/Monitor/MonitorStepLogMonitor";
import MonitorStepTraceMonitor, {
  MonitorStepTraceMonitorUtil,
} from "../../Types/Monitor/MonitorStepTraceMonitor";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "../../Types/Monitor/MonitorStepExceptionMonitor";
import TelemetryRulePreviewUtil, {
  TelemetryRulePreviewAnswer,
} from "../../Types/Monitor/TelemetryRulePreview";
import TelemetryRulePreviewService from "../Services/TelemetryRulePreviewService";
import Metric from "../../Models/AnalyticsModels/Metric";
import ExceptionInstance from "../../Models/AnalyticsModels/ExceptionInstance";
import TelemetryReadAccess from "../Utils/Telemetry/TelemetryReadAccess";
import LlmConversationService, {
  LlmAnswerCounts,
  LlmConversationDetail,
} from "../Services/LlmConversationService";
import MonitorStepLlmMonitor, {
  LlmBadAnswerRule,
  MonitorStepLlmMonitorUtil,
} from "../../Types/Monitor/MonitorStepLlmMonitor";
import { LlmMonitorResponseUtil } from "../../Types/Monitor/LlmMonitor/LlmMonitorResponse";
import InBetween from "../../Types/BaseDatabase/InBetween";
import {
  LLM_ANSWER_STATS_ROUTE,
  LlmAnswerStatsResponse,
  LLM_CONVERSATIONS_ROUTE,
  LLM_CONVERSATION_DEFAULT_LOOKBACK_MS,
  LLM_CONVERSATION_HINT_PADDING_MS,
  LLM_CONVERSATION_MAX_PAGE_SIZE,
  LLM_CONVERSATION_PAGE_SIZE,
  LLM_CONVERSATION_ROUTE,
  LlmConversationKey,
  LlmConversationKeyUtil,
  LlmConversationListResponse,
  readConversationIssueFilter,
  readConversationSort,
  readFilterText,
} from "../../Types/Telemetry/LlmConversationApi";
import {
  LLM_METRIC_USAGE_ROUTE,
  LlmMetricUsageResponse,
  readLlmMetricUsageDimension,
} from "../../Types/Telemetry/LlmMetricUsageApi";
import {
  LLM_SETUP_CHECK_ROUTE,
  LlmSetupCheckResponse,
} from "../../Types/Telemetry/LlmSetupCheckApi";
import {
  LLM_USAGE_ROUTE,
  LlmUsageResponse,
  readLlmUsageDimension,
} from "../../Types/Telemetry/LlmUsageApi";
import LlmMetricUsageReader from "../Utils/Telemetry/LlmMetricUsageReader";
import LlmUsageReader from "../Utils/Telemetry/LlmUsageReader";
import LlmSetupCheckReader from "../Utils/Telemetry/LlmSetupCheckReader";
import PromiseCache from "../Utils/PromiseCache";
import TelemetryReadScopeUtil, {
  TelemetryReadScope,
  TelemetryServiceFilter,
} from "../Utils/Telemetry/TelemetryReadScope";
import ProfileSample from "../../Models/AnalyticsModels/ProfileSample";
import ProfileService from "../Services/ProfileService";
import ProfileSampleService from "../Services/ProfileSampleService";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import Permission from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";
import ProductKey from "../../Types/Product/ProductKey";
import { withProductLevelsOf } from "../../Types/Product/ProductLevels";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import PaymentRequiredException from "../../Types/Exception/PaymentRequiredException";
import SubscriptionPlan, {
  PlanType,
} from "../../Types/Billing/SubscriptionPlan";
import {
  IsBillingEnabled,
  getAllEnvVars,
  parseIntEnvVar,
} from "../EnvironmentConfig";
import RumSession from "../../Models/AnalyticsModels/RumSession";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ResourceFacetResolver from "../Utils/Telemetry/ResourceFacetResolver";
import ResourceFacetPlanner, {
  ListedResourceFacets,
} from "../Utils/Telemetry/ResourceFacetPlanner";
import TimedOutFacets from "../Utils/Telemetry/TimedOutFacets";
import { RESOURCE_FACET_CATALOG_KEYS } from "../../Types/Telemetry/ResourceFacetCatalog";
import HashedAddressSearch, {
  HashedAddressTokens,
} from "../Utils/Telemetry/HashedAddressSearch";
import {
  HashedAddressSignal,
  MAX_HASHED_ADDRESS_SEARCH_TEXTS,
  MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH,
} from "../../Types/Telemetry/HashedAddressSearch";
import ResourceEntityFilter, {
  ResourceEntityScope,
} from "../Utils/Telemetry/ResourceEntityFilter";
import { ResourceEntityFacetSelections } from "../../Types/Telemetry/ResourceEntityFacet";
import RumApplication from "../../Models/DatabaseModels/RumApplication";
import RumApplicationService from "../Services/RumApplicationService";
import Label from "../../Models/DatabaseModels/Label";
import Project from "../../Models/DatabaseModels/Project";
import ProjectService from "../Services/ProjectService";
import TelemetryExceptionService from "../Services/TelemetryExceptionService";
import SessionReplayIdentity from "../Utils/SessionReplay/SessionReplayIdentity";
import SessionIdentity from "../../Utils/Rum/SessionIdentity";
import SessionReplayTargeting from "../Utils/SessionReplay/SessionReplayTargeting";
import SessionReplayUsage from "../Utils/SessionReplay/SessionReplayUsage";
import RumSessionReplayView from "../../Models/DatabaseModels/RumSessionReplayView";
import RumSessionReplayViewService, {
  normalizeSecondsWatched,
} from "../Services/RumSessionReplayViewService";
import SessionReplayReadService, {
  DEFAULT_SESSION_REPLAY_LIST_LIMIT,
  DEFAULT_SESSION_REPLAY_USERS_LIMIT,
  MAX_SESSION_REPLAY_FOR_EXCEPTION_LIMIT,
  MAX_SESSION_REPLAY_LIST_LIMIT,
  MAX_SESSION_REPLAY_SESSION_ID_LENGTH,
  MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE,
  MAX_SESSION_REPLAY_USERS_LIMIT,
  SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS,
  SessionReplayApplicationActivitySummary,
  SessionReplayChunkReadResult,
  SessionReplayExceptionSession,
  SessionReplayExpiredSessionInfo,
  SessionReplayListCursor,
  SessionReplayListFilters,
  SessionReplayListResult,
  SessionReplayManifest,
  SessionReplayResolvedSession,
  SessionReplaySessionHeader,
  SessionReplaySessionIdentity,
  SessionReplaySummary,
  SessionReplayUsersCursor,
  SessionReplayUsersResult,
} from "../Utils/SessionReplay/SessionReplayReadService";
import SessionReplayUserFlowReadService, {
  UserFlowJourneysScope,
} from "../Utils/SessionReplay/SessionReplayUserFlowReadService";
import {
  USER_FLOW_DEFAULT_MAX_SESSIONS,
  USER_FLOW_MAX_SESSIONS,
  UserFlowJourneysResponseDto,
} from "../../Types/Rum/UserFlow";
import SessionReplayHealthCounters, {
  SessionReplayDropCount,
} from "../Utils/SessionReplay/SessionReplayHealthCounters";
import { isSessionErased } from "../Utils/SessionReplay/SessionReplayErasureTombstone";
import NotFoundException from "../../Types/Exception/NotFoundException";
import {
  DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
  MAX_SESSION_REPLAY_CHUNKS_PER_READ,
  MAX_SESSION_REPLAY_READ_BYTES,
  SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH,
  SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS,
  SESSION_REPLAY_MAX_SESSION_MS,
  SESSION_REPLAY_MAX_TAG_KEYS,
  SESSION_REPLAY_MAX_TAG_KEY_LENGTH,
  SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
  SESSION_REPLAY_MAX_USER_REF_LENGTH,
} from "../../Types/Rum/SessionReplay";
import {
  SESSION_REPLAY_SORT_BY_VALUES,
  SessionReplaySortBy,
  parseSessionReplayListCursor,
} from "../../Types/Rum/SessionReplayApi";
import { SessionReplayRefusalCount } from "../../Types/Rum/SessionReplayHealth";
import RumProductAnalyticsReadService from "../Utils/RumProductAnalytics/RumProductAnalyticsReadService";
import {
  DEFAULT_PRODUCT_ANALYTICS_DORMANT_AFTER_DAYS,
  DEFAULT_PRODUCT_ANALYTICS_PEOPLE_LIMIT,
  DEFAULT_PRODUCT_ANALYTICS_PERSON_SESSIONS_LIMIT,
  DEFAULT_PRODUCT_ANALYTICS_TIME_ZONE,
  MAX_PRODUCT_ANALYTICS_OFFSET,
  MAX_PRODUCT_ANALYTICS_PEOPLE_LIMIT,
  MAX_PRODUCT_ANALYTICS_PERSON_SESSIONS_LIMIT,
  PRODUCT_ANALYTICS_BREAKDOWN_LIMIT,
  PRODUCT_ANALYTICS_DIMENSIONS,
  PRODUCT_ANALYTICS_DORMANT_AFTER_DAYS_OPTIONS,
  PRODUCT_ANALYTICS_PEOPLE_FILTERS,
  PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH,
  ProductAnalyticsBreakdownDto,
  ProductAnalyticsDimension,
  ProductAnalyticsPeopleDto,
  ProductAnalyticsPeopleFilter,
  ProductAnalyticsPersonDetailDto,
  ProductAnalyticsSummaryDto,
  ProductAnalyticsTrendDto,
  getProductAnalyticsMaxRangeDays,
  getProductAnalyticsRetentionMonths,
  isProductAnalyticsPersonKey,
  toProductAnalyticsTimeZone,
} from "../../Types/Rum/ProductAnalytics";
import RumProductAnalyticsEventReadService from "../Utils/RumProductAnalytics/RumProductAnalyticsEventReadService";
import {
  PRODUCT_ANALYTICS_EVENT_KINDS,
  ProductAnalyticsEventKind,
} from "../../Types/Rum/ProductAnalyticsEvents";
import {
  DEFAULT_PRODUCT_ANALYTICS_FUNNEL_WINDOW_MS,
  PRODUCT_ANALYTICS_FUNNEL_MAX_STEPS,
  PRODUCT_ANALYTICS_FUNNEL_MIN_STEPS,
  PRODUCT_ANALYTICS_FUNNEL_WINDOWS_MS,
  PRODUCT_ANALYTICS_MAX_SEGMENT_FILTERS,
  PRODUCT_ANALYTICS_RETENTION_PERIODS,
  ProductAnalyticsEventBreakdownDto,
  ProductAnalyticsEventNamesDto,
  ProductAnalyticsEventPropertiesDto,
  ProductAnalyticsEventRef,
  ProductAnalyticsEventTrendDto,
  ProductAnalyticsFieldRef,
  ProductAnalyticsFunnelDto,
  ProductAnalyticsRetentionDto,
  ProductAnalyticsRetentionPeriod,
  ProductAnalyticsSegmentFilter,
  toProductAnalyticsEventRef,
  toProductAnalyticsFieldRef,
  toProductAnalyticsSegmentFilter,
} from "../../Types/Rum/ProductAnalyticsEventReads";
import zlib from "zlib";
import { promisify } from "util";
import OldestKeyMap from "../../Utils/OldestKeyMap";

const router: ExpressRouter = Express.getRouter();

/*
 * Shared guards for every bespoke telemetry route in this file. These routes
 * don't go through BaseAnalyticsAPI, so nothing downstream re-checks
 * authorization: the tenantId comes straight from a caller-controlled header
 * and UserMiddleware lets tokenless requests through as Public. Every route
 * must therefore demand an authenticated principal that holds a
 * telemetry-read permission on that tenant before any data is queried.
 * Each guard's permission list mirrors the table-level read access control
 * declared on the corresponding analytics model, keeping these routes
 * exactly as permissive as the model-backed CRUD APIs for the same signal -
 * the Read All Operational Resources wildcard included, for the signals whose
 * model is an operational resource (all of them but security events).
 *
 * Guards are declared before any route registration: route registration
 * executes at module load, and spreading a const declared further down the
 * file would throw at startup (temporal dead zone).
 */
type ReadAccessGuardFactory = (
  permissions: Array<Permission>,
  wildcard?: Permission | undefined,
) => Array<RequestHandler>;

// An authenticated principal holding any of these permissions on the tenant.
const createReadAccessGuard: ReadAccessGuardFactory = (
  permissions: Array<Permission>,
  wildcard?: Permission | undefined,
): Array<RequestHandler> => {
  return [
    UserMiddleware.getUserMiddleware,
    UserMiddleware.requireUserAuthentication,
    UserMiddleware.requirePermission({
      permissions: permissions,
      wildcard: wildcard,
    }),
  ];
};

type TelemetryReadAccessGuardFactory = (
  signalReadPermission: Permission,
) => Array<RequestHandler>;

// The read list of the operational telemetry models (Log, Span, ...).
const createTelemetryReadAccessGuard: TelemetryReadAccessGuardFactory = (
  signalReadPermission: Permission,
): Array<RequestHandler> => {
  return createReadAccessGuard(
    [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
      signalReadPermission,
    ],
    Permission.ReadAllOperationalResources,
  );
};

// Mirrors the read access control declared on the Log analytics model.
const requireLogReadAccess: Array<RequestHandler> =
  createTelemetryReadAccessGuard(Permission.ReadTelemetryServiceLog);

// Mirrors the read access control declared on the Span analytics model.
const requireTraceReadAccess: Array<RequestHandler> =
  createTelemetryReadAccessGuard(Permission.ReadTelemetryServiceTraces);

/*
 * The read access control declared on the Metric analytics model itself
 * (the Telemetry Service Metrics permission, or a role that reads
 * telemetry), so these routes let in exactly who the model-backed CRUD API
 * lets read metrics, and cannot drift from it.
 */
const requireMetricReadAccess: Array<RequestHandler> = createReadAccessGuard(
  getMetricReadPermissions(),
  Permission.ReadAllOperationalResources,
);

/*
 * Mirrors the read access control declared on the ExceptionInstance
 * analytics model.
 */
const requireExceptionReadAccess: Array<RequestHandler> =
  createTelemetryReadAccessGuard(Permission.ReadTelemetryException);

/*
 * Mirrors the read access control declared on the Profile / ProfileSample
 * analytics models.
 */
const requireProfileReadAccess: Array<RequestHandler> =
  createTelemetryReadAccessGuard(Permission.ReadTelemetryServiceProfiles);

/*
 * Mirrors the read access control declared on the SecurityEvent analytics
 * model - which, unlike every other signal above, is NOT the telemetry list.
 * Security events read through the Security tiers only, so this route cannot
 * be built from createTelemetryReadAccessGuard: doing so would leave the
 * attribute endpoints open to ProjectMember and the Telemetry tiers while the
 * model-backed CRUD API refused them, and the attribute keys and values of a
 * SIEM table are themselves the sensitive part - usernames, hostnames, source
 * IPs, and every value seen for them.
 */
const requireSecurityEventReadAccess: Array<RequestHandler> = [
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
      Permission.SecurityMember,
      Permission.SecurityViewer,
      Permission.ReadSecurityEvent,
    ],
  }),
];

router.post(
  "/telemetry/metrics/get-attributes",
  ...requireMetricReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributes(req, res, next, TelemetryType.Metric);
  },
);

router.post(
  "/telemetry/metrics/get-attribute-values",
  ...requireMetricReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributeValues(req, res, next, TelemetryType.Metric);
  },
);

router.post(
  "/telemetry/logs/get-attributes",
  ...requireLogReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributes(req, res, next, TelemetryType.Log);
  },
);

router.post(
  "/telemetry/logs/get-attribute-values",
  ...requireLogReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributeValues(req, res, next, TelemetryType.Log);
  },
);

router.post(
  "/telemetry/traces/get-attributes",
  ...requireTraceReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributes(req, res, next, TelemetryType.Trace);
  },
);

router.post(
  "/telemetry/traces/get-attribute-values",
  ...requireTraceReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributeValues(req, res, next, TelemetryType.Trace);
  },
);

router.post(
  "/telemetry/exceptions/get-attributes",
  ...requireExceptionReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributes(req, res, next, TelemetryType.Exception);
  },
);

router.post(
  "/telemetry/exceptions/get-attribute-values",
  ...requireExceptionReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributeValues(req, res, next, TelemetryType.Exception);
  },
);

/*
 * Lazily resolves an exception's parsed stack frames against the source
 * maps uploaded for its (service, release) pair — see the TelemetrySourceMap
 * model. Guarded by exception read access, not source-map read access, on
 * purpose: anyone who may see the exception may see the few original source
 * lines around its crash site (the snippets in the response). Bulk access to
 * whole maps stays restricted by the model's own column ACL on `content`.
 * That is a deliberate trade-off, not an oversight: a caller with exception
 * read access could reconstruct larger stretches of sourcesContent by
 * probing many line/column pairs across requests, exactly as they could in
 * Sentry or Elastic. The content column ACL exists to prevent trivial bulk
 * export, not to be an information-flow boundary against a team member who
 * is already trusted to read the project's exceptions.
 *
 * Tenant safety: source maps are queried by (tenantId from the authorized
 * request, serviceId from the body). A serviceId belonging to a different
 * project simply matches no maps — nothing cross-tenant can be read.
 */
router.post(
  "/telemetry/exceptions/resolve-stack-trace",
  ...requireExceptionReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      if (!body["serviceId"] || typeof body["serviceId"] !== "string") {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("serviceId is required"),
        );
      }

      if (
        !body["serviceVersion"] ||
        typeof body["serviceVersion"] !== "string"
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("serviceVersion is required"),
        );
      }

      if (!Array.isArray(body["frames"])) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("frames must be an array of stack frames"),
        );
      }

      /*
       * Bound the array before sanitizing it. sanitizeMinifiedStackFrames
       * never throws and never truncates, so without this the only limit on
       * the work a caller can ask for is the body-size cap.
       */
      if (
        (body["frames"] as Array<unknown>).length >
        MAX_FRAMES_PER_RESOLVE_REQUEST
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `frames must contain at most ${MAX_FRAMES_PER_RESOLVE_REQUEST} stack frames.`,
          ),
        );
      }

      const frames: Array<MinifiedStackFrame> =
        SourceMapResolver.sanitizeMinifiedStackFrames(body["frames"]);

      const serviceId: ObjectID = new ObjectID(body["serviceId"] as string);

      /*
       * A service whose exceptions the caller may not read resolves the way
       * a service with no source maps does: every frame left as it is.
       */
      const exceptionScope: TelemetryReadScope =
        await TelemetryReadAccess.getScope(ExceptionInstance, databaseProps);

      const result: ResolveStackTraceResult = TelemetryReadScopeUtil.isReadable(
        exceptionScope,
        serviceId,
      )
        ? await TelemetrySourceMapService.resolveFramesForService({
            projectId: databaseProps.tenantId,
            serviceId: serviceId,
            serviceVersion: body["serviceVersion"] as string,
            frames: frames,
          })
        : {
            frames: frames.map((frame: MinifiedStackFrame) => {
              return { ...frame, resolved: false };
            }),
            resolvedCount: 0,
            sourceMapCount: 0,
            sourceMapsSkippedForSize: 0,
          };

      return Response.sendJsonObjectResponse(
        req,
        res,
        result as unknown as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Security events flatten their whole source payload into `attributes`, so
 * these are what backs the "add an attribute column" picker on the security
 * events table — the keys differ per event class and per source, so there is
 * no fixed list the UI could ship.
 */
router.post(
  "/telemetry/security-events/get-attributes",
  ...requireSecurityEventReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributes(req, res, next, TelemetryType.SecurityEvent);
  },
);

router.post(
  "/telemetry/security-events/get-attribute-values",
  ...requireSecurityEventReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributeValues(req, res, next, TelemetryType.SecurityEvent);
  },
);

type GetAttributesFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  telemetryType: TelemetryType,
) => Promise<void>;

const getAttributes: GetAttributesFunction = async (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  telemetryType: TelemetryType,
) => {
  try {
    const databaseProps: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    if (!databaseProps) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Invalid User Sesssion"),
      );
    }

    if (!databaseProps.tenantId) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Invalid Project ID"),
      );
    }

    const metricName: string | undefined =
      req.body["metricName"] && typeof req.body["metricName"] === "string"
        ? (req.body["metricName"] as string)
        : undefined;

    // A signal with no attributes to offer (profiles) has nothing to scope.
    if (
      !TelemetryAttributeService.hasAttributeSource(telemetryType, metricName)
    ) {
      return Response.sendJsonObjectResponse(req, res, {
        attributes: [],
      });
    }

    const serviceFilter: TelemetryServiceFilter =
      await TelemetryReadAccess.getServiceFilter({
        modelType: TelemetryReadAccess.getModelForTelemetryType(telemetryType),
        props: databaseProps,
      });

    const attributes: string[] =
      await TelemetryAttributeService.fetchAttributes({
        projectId: databaseProps.tenantId,
        telemetryType,
        metricName,
        serviceFilter,
      });

    return Response.sendJsonObjectResponse(req, res, {
      attributes: attributes,
    });
  } catch (err: any) {
    next(err);
  }
};

type GetAttributeValuesFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  telemetryType: TelemetryType,
) => Promise<void>;

/*
 * An edge of a value lookup's window: an ISO date string, or nothing. Any
 * other value is refused rather than read as "no window", so a client that
 * sends a broken range hears about it.
 */
const readLookupTime: (value: unknown, name: string) => Date | undefined = (
  value: unknown,
  name: string,
): Date | undefined => {
  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  const time: Date | null = typeof value === "string" ? new Date(value) : null;

  if (!time || !Number.isFinite(time.getTime())) {
    throw new BadDataException(`${name} must be a date`);
  }

  return time;
};

const getAttributeValues: GetAttributeValuesFunction = async (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  telemetryType: TelemetryType,
) => {
  try {
    const databaseProps: DatabaseCommonInteractionProps =
      await CommonAPI.getDatabaseCommonInteractionProps(req);

    if (!databaseProps) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Invalid User Session"),
      );
    }

    if (!databaseProps.tenantId) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Invalid Project ID"),
      );
    }

    const attributeKey: string | undefined =
      req.body["attributeKey"] && typeof req.body["attributeKey"] === "string"
        ? (req.body["attributeKey"] as string)
        : undefined;

    if (!attributeKey) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("attributeKey is required"),
      );
    }

    const metricName: string | undefined =
      req.body["metricName"] && typeof req.body["metricName"] === "string"
        ? (req.body["metricName"] as string)
        : undefined;

    const searchText: string | undefined =
      req.body["searchText"] && typeof req.body["searchText"] === "string"
        ? (req.body["searchText"] as string)
        : undefined;

    /*
     * A dashboard variable that picks among one kind of resource asks for
     * that kind's values only (DashboardResourceScope, issue #11258). A name
     * this build does not know is refused rather than ignored, so a picker
     * never quietly lists the whole project as one kind.
     */
    const resourceScopeValue: unknown = req.body["resourceScope"];
    if (
      resourceScopeValue !== undefined &&
      resourceScopeValue !== null &&
      !isDashboardResourceScope(resourceScopeValue)
    ) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException(
          "This variable's Resource Type is not one OneUptime knows. Choose its Resource Type again in the dashboard's Variables.",
        ),
      );
    }
    const resourceScope: DashboardResourceScope | undefined =
      isDashboardResourceScope(resourceScopeValue)
        ? resourceScopeValue
        : undefined;

    /*
     * The time range the reader is looking at, so the values offered are
     * those of the rows on screen (issue #4708). Optional: without it the
     * lookup reads the last day, as it always has.
     */
    const startTime: Date | undefined = readLookupTime(
      req.body["startTime"],
      "startTime",
    );
    const endTime: Date | undefined = readLookupTime(
      req.body["endTime"],
      "endTime",
    );

    if (startTime && endTime && startTime.getTime() > endTime.getTime()) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("startTime must not be after endTime"),
      );
    }

    // A signal with no attributes to offer (profiles) has nothing to scope.
    if (
      !TelemetryAttributeService.hasAttributeSource(telemetryType, metricName)
    ) {
      return Response.sendJsonObjectResponse(req, res, {
        values: [],
      });
    }

    const serviceFilter: TelemetryServiceFilter =
      await TelemetryReadAccess.getServiceFilter({
        modelType: TelemetryReadAccess.getModelForTelemetryType(telemetryType),
        props: databaseProps,
      });

    const values: string[] =
      await TelemetryAttributeService.fetchAttributeValues({
        projectId: databaseProps.tenantId,
        telemetryType,
        metricName,
        attributeKey,
        searchText,
        serviceFilter,
        startTime,
        endTime,
        resourceScope,
      });

    return Response.sendJsonObjectResponse(req, res, {
      values: values,
    });
  } catch (err: any) {
    next(err);
  }
};

function hasNoTimedOutFacets(result: JSONObject): boolean {
  const timedOut: unknown = result["timedOutFacets"];
  return !Array.isArray(timedOut) || timedOut.length === 0;
}

/*
 * Snapped-window Redis + SingleFlight cache for telemetry histogram and facet
 * endpoints. Always called AFTER TelemetryReadAccess scoping, resource-scope
 * resolution, and hashed-address expansion so every permission and filter
 * dimension is baked into the cache key.
 */
async function runWithTelemetryWindowCache(data: {
  namespace: string;
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  keyPayload: unknown;
  work: () => Promise<JSONObject>;
  shouldCache?: ((result: JSONObject) => boolean) | undefined;
}): Promise<JSONObject> {
  const bucket: SnappedWindowBucket = SnappedWindowCache.getBucketForWindow(
    data.startTime,
    data.endTime,
  );
  const rawKey: string = SnappedWindowCache.stableSerialize(
    data.keyPayload,
    bucket.bucketMs,
  );
  const cacheKey: string = `${data.projectId.toString()}:${SnappedWindowCache.hashKey(rawKey)}`;

  return await SnappedWindowCache.getOrCompute({
    namespace: data.namespace,
    key: cacheKey,
    ttlSeconds: bucket.ttlSeconds,
    work: data.work,
    shouldCache: data.shouldCache,
  });
}

// --- Log Histogram Endpoint ---

router.post(
  "/telemetry/logs/histogram",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      /*
       * One reading of the clock for both default edges. Two readings can
       * land a millisecond apart, making the default hour 60m + 1ms long -
       * which tips the bucket size from one minute to five.
       */
      const now: Date = OneUptimeDate.getCurrentDate();

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(now, -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : now;

      const bucketSizeInMinutes: number =
        (body["bucketSizeInMinutes"] as number) ||
        computeDefaultBucketSize(startTime, endTime);

      const timezone: Timezone | undefined = readHistogramTimezone(body);

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const entityKeys: Array<string> | undefined = body["entityKeys"]
        ? (body["entityKeys"] as Array<string>)
        : undefined;

      const severityTexts: Array<string> | undefined = body["severityTexts"]
        ? (body["severityTexts"] as Array<string>)
        : undefined;

      const bodySearchText: string | undefined = body["bodySearchText"]
        ? (body["bodySearchText"] as string)
        : undefined;

      const traceIds: Array<string> | undefined = body["traceIds"]
        ? (body["traceIds"] as Array<string>)
        : undefined;

      const spanIds: Array<string> | undefined = body["spanIds"]
        ? (body["spanIds"] as Array<string>)
        : undefined;

      const sessionIds: Array<string> | undefined = body["sessionIds"]
        ? (body["sessionIds"] as Array<string>)
        : undefined;

      const attributes: LogAttributeFilters | undefined = body["attributes"]
        ? (body["attributes"] as LogAttributeFilters)
        : undefined;

      const resourceScopes: Array<ResourceEntityScope> | undefined =
        await resolveResourceScopesFromBody(body, databaseProps.tenantId);

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Log,
          props: databaseProps,
          requested: serviceIds,
          excluded: readExcludedServiceIds(body),
        });

      const request: HistogramRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        bucketSizeInMinutes,
        timezone,
        ...serviceFilter,
        entityKeys,
        resourceScopes,
        severityTexts,
        excludedSeverityTexts: readStringListField(
          body,
          "excludedSeverityTexts",
        ),
        bodySearchText,
        traceIds,
        spanIds,
        sessionIds,
        attributes,
        hashedAddresses: await hashedAddressesOf(
          HashedAddressSignal.Logs,
          databaseProps.tenantId,
          { bodySearchText, attributes },
        ),
      };

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-logs-histogram",
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        keyPayload: request,
        work: async (): Promise<JSONObject> => {
          const buckets: Array<HistogramBucket> =
            await LogAggregationService.getHistogram(request);

          /*
           * Each bucket is labelled with its start only. The chart needs the
           * width too: without it a click on one bar could only zoom into a
           * window zero seconds wide.
           */
          return {
            buckets: buckets as unknown as JSONObject,
            bucketSizeInMinutes: bucketSizeInMinutes,
            ...dayBarTimezoneField(bucketSizeInMinutes, timezone),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- A search for an IP address, matched by its hash token too (#10418) ---

/*
 * The texts of a search an explorer asks about: a list of strings, as many
 * and as long as one question may hold (MAX_HASHED_ADDRESS_SEARCH_TEXTS),
 * refused with a 400 otherwise.
 */
const readHashedAddressSearchTexts: (body: JSONObject) => Array<string> = (
  body: JSONObject,
): Array<string> => {
  const texts: unknown = body?.["texts"];

  if (!Array.isArray(texts)) {
    throw new BadDataException(
      "Send the texts of the search, as a list of strings in texts.",
    );
  }

  if (texts.length > MAX_HASHED_ADDRESS_SEARCH_TEXTS) {
    throw new BadDataException(
      `A search is asked about at most ${MAX_HASHED_ADDRESS_SEARCH_TEXTS} texts at once.`,
    );
  }

  return texts.map((text: unknown): string => {
    if (typeof text !== "string") {
      throw new BadDataException("Each text of the search is a string.");
    }

    if (text.length > MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH) {
      throw new BadDataException(
        `A text of the search is at most ${MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH} characters long.`,
      );
    }

    return text;
  });
};

/*
 * Which addresses a search also matched by their hash token: what an
 * explorer says once, above its results ("Includes records where this
 * address was hashed."). The explorer sends the texts its search compares
 * on the fields a search for an address reads (getHashedAddressSearchTexts,
 * the same fields the read binds), and hears back the addresses among them
 * that its search matches by the project's token - none when the project
 * hashes no addresses out of the signal. Read with the signal's own read
 * access, and held to the caller's read scope: a caller who may read none
 * of the signal's records hears of no address, as their search shows none.
 * It reads the project's scrub rules and no record, and names no address
 * the person did not type.
 */
const answerHashedAddressSearch: (data: {
  signal: HashedAddressSignal;
  modelType: typeof Log | typeof Span | typeof ExceptionInstance;
  req: ExpressRequest;
  res: ExpressResponse;
}) => Promise<void> = async (data: {
  signal: HashedAddressSignal;
  modelType: typeof Log | typeof Span | typeof ExceptionInstance;
  req: ExpressRequest;
  res: ExpressResponse;
}): Promise<void> => {
  const databaseProps: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(data.req);

  if (!databaseProps?.tenantId) {
    return Response.sendErrorResponse(
      data.req,
      data.res,
      new BadDataException(
        "A search for hashed addresses needs a project: send its ID in the tenantid header.",
      ),
    );
  }

  const texts: Array<string> = readHashedAddressSearchTexts(
    data.req.body as JSONObject,
  );

  const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
    data.modelType,
    databaseProps,
  );

  const readsNoRecord: boolean =
    TelemetryReadScopeUtil.getReadableIds(scope)?.length === 0;

  const addresses: Array<string> = readsNoRecord
    ? []
    : await HashedAddressSearch.getAddressesMatchedByToken({
        projectId: databaseProps.tenantId,
        signal: data.signal,
        texts,
      });

  return Response.sendJsonObjectResponse(data.req, data.res, {
    addresses: addresses,
  });
};

router.post(
  "/telemetry/logs/hashed-address-search",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      await answerHashedAddressSearch({
        signal: HashedAddressSignal.Logs,
        modelType: Log,
        req,
        res,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

router.post(
  "/telemetry/traces/hashed-address-search",
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      await answerHashedAddressSearch({
        signal: HashedAddressSignal.Traces,
        modelType: Span,
        req,
        res,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

router.post(
  "/telemetry/exceptions/hashed-address-search",
  ...requireExceptionReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      await answerHashedAddressSearch({
        signal: HashedAddressSignal.Exceptions,
        modelType: ExceptionInstance,
        req,
        res,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Log Facets Endpoint ---

router.post(
  "/telemetry/logs/facets",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const facetKeys: Array<string> = body["facetKeys"]
        ? (body["facetKeys"] as Array<string>)
        : ["severityText", "primaryEntityId"];

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const limit: number = (body["limit"] as number) || 500;

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const entityKeys: Array<string> | undefined = body["entityKeys"]
        ? (body["entityKeys"] as Array<string>)
        : undefined;

      const severityTexts: Array<string> | undefined = body["severityTexts"]
        ? (body["severityTexts"] as Array<string>)
        : undefined;

      const bodySearchText: string | undefined = body["bodySearchText"]
        ? (body["bodySearchText"] as string)
        : undefined;

      const traceIds: Array<string> | undefined = body["traceIds"]
        ? (body["traceIds"] as Array<string>)
        : undefined;

      const spanIds: Array<string> | undefined = body["spanIds"]
        ? (body["spanIds"] as Array<string>)
        : undefined;

      const sessionIds: Array<string> | undefined = body["sessionIds"]
        ? (body["sessionIds"] as Array<string>)
        : undefined;

      const attributes: LogAttributeFilters | undefined = body["attributes"]
        ? (body["attributes"] as LogAttributeFilters)
        : undefined;

      /*
       * Per-facet partial-match filter applied at the Postgres source-of-truth
       * lookup stage. Only consulted for resource facets (primaryEntityId and
       * every ResourceFacetCatalog key — hostId / kubernetesClusterId / ...)
       * — other facets continue to filter client-side over the loaded value
       * list.
       */
      const facetSearchText: Record<string, string> | undefined = body[
        "facetSearchText"
      ]
        ? (body["facetSearchText"] as Record<string, string>)
        : undefined;

      /*
       * Capture tenantId locally so TypeScript narrowing survives the
       * async closure below (narrowing is lost across closure boundaries).
       */
      const projectId: ObjectID = databaseProps.tenantId;

      const resourceScopes: Array<ResourceEntityScope> | undefined =
        await resolveResourceScopesFromBody(body, projectId);

      // The resources whose logs the caller may read: counted and listed.
      const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        Log,
        databaseProps,
      );
      const serviceFilter: TelemetryServiceFilter =
        TelemetryReadScopeUtil.toServiceFilter(
          scope,
          serviceIds,
          readExcludedServiceIds(body),
        );
      const excludedSeverityTexts: Array<string> | undefined =
        readStringListField(body, "excludedSeverityTexts");

      /*
       * One ClickHouse GROUP BY per facet, in parallel so a slow facet can't
       * starve the endpoint; per-facet errors degrade gracefully to [].
       * Resource facets come back as the Postgres source-of-truth list
       * (filtered by facetSearchText, enriched with displayName) with those
       * counts merged in, so low-volume resources stay visible and search
       * reaches resources outside the window. Their lists are fetched FIRST:
       * a resource type the project has none of skips its ClickHouse scan
       * entirely (see ResourceFacetPlanner). Two or more that listed rows -
       * Services and each resource type - share ONE count (#12698): every
       * type that logs all day lies all through the window, so a count per
       * type read the window again for each. A facet whose count was
       * stopped at the time limit is named in timedOutFacets, so the sidebar
       * says so rather than show "No values" or every resource at 0.
       */
      const hashedAddresses: HashedAddressTokens | undefined =
        await hashedAddressesOf(HashedAddressSignal.Logs, projectId, {
          bodySearchText,
          attributes,
        });

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-logs-facets",
        projectId,
        startTime,
        endTime,
        keyPayload: {
          projectId,
          scope,
          serviceFilter,
          facetKeys,
          facetSearchText,
          limit,
          startTime,
          endTime,
          entityKeys,
          resourceScopes,
          severityTexts,
          excludedSeverityTexts,
          bodySearchText,
          traceIds,
          spanIds,
          sessionIds,
          attributes,
          hashedAddresses,
        },
        shouldCache: hasNoTimedOutFacets,
        work: async (): Promise<JSONObject> => {
          const timedOutFacets: TimedOutFacets = new TimedOutFacets();

          // What every count reads: the window, scope and filters.
          const counted: Omit<FacetRequest, "facetKey"> = {
            projectId,
            startTime,
            endTime,
            limit,
            ...serviceFilter,
            entityKeys,
            resourceScopes,
            severityTexts,
            excludedSeverityTexts,
            bodySearchText,
            traceIds,
            spanIds,
            sessionIds,
            attributes,
            hashedAddresses,
          };

          const facets: Record<
            string,
            Array<FacetValue>
          > = await ResourceFacetPlanner.countPerFacet({
            projectId,
            facetKeys,
            facetSearchText,
            limit,
            scope,
            countFacet: (facetKey: string): Promise<Array<FacetValue>> => {
              const request: FacetRequest = { ...counted, facetKey };
              return timedOutFacets.watch(facetKey, () => {
                return LogAggregationService.getFacetValues(request);
              });
            },
            /*
             * One read for the resource facets that listed rows: a stop at
             * the time limit leaves each of them uncounted, and names each.
             */
            countResourceFacets: (
              resourceFacetKeys: Array<string>,
            ): Promise<Record<string, Array<FacetValue>>> => {
              const request: LogResourceFacetsRequest = {
                ...counted,
                facetKeys: resourceFacetKeys,
              };
              return timedOutFacets.watch(resourceFacetKeys, () => {
                return LogAggregationService.getResourceFacetValues(request);
              });
            },
          });

          return {
            facets: facets as unknown as JSONObject,
            timedOutFacets: timedOutFacets.toArray(),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/**
 * Resolve the `resourceFilters` field — the explorers' non-Service resource
 * facet selections (any ResourceFacetCatalog type: host / Kubernetes cluster
 * / Proxmox cluster / serverless function / ...), sent as Postgres ids —
 * into the scopes the aggregation services compile.
 *
 * Kept out of the sync body parsers because turning an id into an entity
 * key needs a Postgres round trip: the id names a row whose identifying
 * value (`hostIdentifier` / `clusterIdentifier` / a cluster `name` / ...) is
 * what ingest hashed into `entityKeys` and stamped as a resource attribute.
 * Types without such an identity keep an id-only scope (see
 * ResourceEntityFilter).
 *
 * `excludedResourceFilters` is the same shape for the resources the reader
 * left out (an explorer's "Host is not web-01"): each compiles to the same
 * scope, negated as one group (ResourceEntityScope.isExcluded).
 *
 * Returns undefined when nothing was selected so the request field stays
 * absent rather than becoming an empty array.
 */
async function resolveResourceScopesFromBody(
  body: JSONObject,
  projectId: ObjectID,
): Promise<Array<ResourceEntityScope> | undefined> {
  const scopes: Array<ResourceEntityScope> = [];

  for (const [field, isExcluded] of [
    ["resourceFilters", false],
    ["excludedResourceFilters", true],
  ] as Array<[string, boolean]>) {
    const selections: ResourceEntityFacetSelections =
      ResourceEntityFilter.parseSelections(
        body[field] as JSONObject | undefined,
      );

    if (Object.keys(selections).length === 0) {
      continue;
    }

    scopes.push(
      ...(await ResourceEntityFilter.resolveScopes({
        projectId,
        selections,
        ...(isExcluded ? { isExcluded: true } : {}),
      })),
    );
  }

  return scopes.length > 0 ? scopes : undefined;
}

/*
 * A body field that lists strings, read defensively: entries that are not
 * a non-empty string are dropped, and a list left empty is no list, so it
 * can never narrow a read to nothing.
 */
function readStringListField(
  body: JSONObject,
  field: string,
): Array<string> | undefined {
  const raw: unknown = body[field];

  if (!Array.isArray(raw)) {
    return undefined;
  }

  const values: Array<string> = Array.from(
    new Set<string>(
      (raw as Array<unknown>).filter((value: unknown): value is string => {
        return typeof value === "string" && value.length > 0;
      }),
    ),
  );

  return values.length > 0 ? values : undefined;
}

/*
 * The resources a caller asked to leave out (`excludedServiceIds`, an
 * explorer's "Service is not checkout"). Ids only: an entry that is not one
 * is dropped, which leaves out less and so can never show a row the caller's
 * read scope does not reach - that scope is applied beside it either way
 * (TelemetryReadScopeUtil.toServiceFilter).
 */
function readExcludedServiceIds(body: JSONObject): Array<string> | undefined {
  const ids: Array<string> = (
    readStringListField(body, "excludedServiceIds") || []
  ).filter((id: string): boolean => {
    return ObjectID.isValidUUID(id);
  });

  return ids.length > 0 ? ids : undefined;
}

/*
 * Numbers a body field lists. Numeric strings are read as numbers, as the
 * kept status codes are (parseTraceFilterBody); anything else is dropped.
 */
function readNumberListField(
  body: JSONObject,
  field: string,
): Array<number> | undefined {
  const raw: unknown = body[field];

  if (!Array.isArray(raw)) {
    return undefined;
  }

  const values: Array<number> = (raw as Array<unknown>)
    .filter((value: unknown): boolean => {
      return (
        typeof value === "number" ||
        (typeof value === "string" && value.trim().length > 0)
      );
    })
    .map((value: unknown): number => {
      return typeof value === "number" ? value : Number(value);
    })
    .filter((value: number): boolean => {
      return Number.isFinite(value);
    });

  return values.length > 0 ? Array.from(new Set<number>(values)) : undefined;
}

/*
 * The wire shape of an attribute filter map — the same for logs, traces and
 * metrics, so it is structurally assignable to each service's own filter
 * type.
 */
type ParsedAttributeFilters = Record<
  string,
  string | Array<string> | { _type: string; value?: unknown }
>;

/*
 * Parse the `attributes` body field.
 *
 * Three shapes are legal: a single value (`= v`), a list of values
 * (`IN (...)`, what a multi-select dashboard variable resolves to), and a
 * serialized QueryOperator (`{_type: "Wildcard", value: ["api-*"]}`) for
 * every other operator the search grammar can produce. Everything else is
 * dropped, and an array left empty by the string filtering is dropped too so
 * it cannot narrow to nothing.
 *
 * The operator shape used to be dropped here, which is worse than rejecting
 * it: a wildcard filter arrived as "no filter", so the chart showed the whole
 * project beside a list narrowed to a handful of spans. `_type` is only
 * checked for being a string — the compiler in AttributeFilterStatement
 * answers an unknown operator with a 400.
 */
function parseAttributeFilterRecord(
  raw: unknown,
): ParsedAttributeFilters | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return undefined;
  }

  const filters: ParsedAttributeFilters = {};

  for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof value === "string") {
      filters[key] = value;
      continue;
    }

    if (Array.isArray(value)) {
      const values: Array<string> = (value as Array<unknown>).filter(
        (v: unknown): v is string => {
          return typeof v === "string";
        },
      );
      if (values.length > 0) {
        filters[key] = values;
      }
      continue;
    }

    if (
      value &&
      typeof value === "object" &&
      typeof (value as Record<string, unknown>)["_type"] === "string"
    ) {
      filters[key] = value as { _type: string; value?: unknown };
    }
  }

  if (Object.keys(filters).length === 0) {
    return undefined;
  }

  return filters;
}

/*
 * An exception scope that is present but malformed is a client bug, and
 * dropping it would silently chart every span in the project under an
 * exception's heading — so it is refused instead.
 */
function parseTraceExceptionScope(
  raw: unknown,
): TraceFilters["exceptionScope"] {
  if (raw === undefined || raw === null) {
    return undefined;
  }

  const scope: TraceFilters["exceptionScope"] | null =
    parseExceptionSpanScope(raw);

  if (!scope) {
    throw new BadDataException(
      "exceptionScope must have a fingerprint and, optionally, a primaryEntityId UUID.",
    );
  }

  return scope;
}

/*
 * Shared body parsing for every trace aggregation endpoint (histogram,
 * facets, analytics). Defensive about shapes: arrays are validated and
 * filtered to strings, booleans/numbers use strict typeof checks (JSON null
 * or a stringly-typed value must mean "no filter", never an active
 * predicate).
 */
function parseTraceFilterBody(body: JSONObject): TraceFilters {
  const serviceIds: Array<ObjectID> | undefined = Array.isArray(
    body["serviceIds"],
  )
    ? (body["serviceIds"] as Array<unknown>)
        .filter((v: unknown): v is string => {
          return typeof v === "string";
        })
        .map((id: string) => {
          return new ObjectID(id);
        })
    : undefined;

  const stringArray: (key: string) => Array<string> | undefined = (
    key: string,
  ): Array<string> | undefined => {
    return Array.isArray(body[key])
      ? (body[key] as Array<unknown>).filter((v: unknown): v is string => {
          return typeof v === "string";
        })
      : undefined;
  };

  /*
   * Numeric strings are coerced (stringly-typed clients worked before the
   * parsing was centralized) — dropping them would silently widen the
   * filter to all statuses.
   */
  const statusCodes: Array<number> | undefined = Array.isArray(
    body["statusCodes"],
  )
    ? (body["statusCodes"] as Array<unknown>)
        .map((v: unknown): number => {
          return typeof v === "number" ? v : Number(v);
        })
        .filter((v: number): boolean => {
          return Number.isFinite(v);
        })
    : undefined;

  const stringRecord: (key: string) => Record<string, string> | undefined = (
    key: string,
  ): Record<string, string> | undefined => {
    const raw: unknown = body[key];
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return undefined;
    }
    const entries: Array<[string, string]> = Object.entries(
      raw as Record<string, unknown>,
    ).filter((entry: [string, unknown]): entry is [string, string] => {
      return typeof entry[1] === "string";
    });
    if (entries.length === 0) {
      return undefined;
    }
    return Object.fromEntries(entries);
  };

  /*
   * What the reader left out - "Status is not Error", "Span Name is not GET
   * /health" - read like the kept lists beside them. The services left out
   * join the ones a block takes away (scopeTraceFilters).
   */
  const excludedServiceIds: Array<string> | undefined =
    readExcludedServiceIds(body);

  return {
    serviceIds,
    excludedServiceIds: excludedServiceIds
      ? excludedServiceIds.map((id: string): ObjectID => {
          return new ObjectID(id);
        })
      : undefined,
    entityKeys: stringArray("entityKeys"),
    statusCodes,
    spanKinds: stringArray("spanKinds"),
    spanNames: stringArray("spanNames"),
    excludedStatusCodes: readNumberListField(body, "excludedStatusCodes"),
    excludedSpanKinds: readStringListField(body, "excludedSpanKinds"),
    excludedSpanNames: readStringListField(body, "excludedSpanNames"),
    /*
     * spanNameSearches is the only multiplicative filter (one ILIKE
     * predicate per entry) — cap it. The dashboard sends at most one.
     */
    spanNameSearches: stringArray("spanNameSearches")?.slice(0, 10),
    spanIds: stringArray("spanIds"),
    traceIds: stringArray("traceIds"),
    nameSearchText:
      typeof body["nameSearchText"] === "string" && body["nameSearchText"]
        ? (body["nameSearchText"] as string)
        : undefined,
    statusMessageSearchText:
      typeof body["statusMessageSearchText"] === "string" &&
      body["statusMessageSearchText"]
        ? (body["statusMessageSearchText"] as string)
        : undefined,
    statusMessages: stringArray("statusMessages"),
    /*
     * Strict boolean check — unlike rootOnly, a coerced `false` is a
     * meaningful predicate here (JSON null must mean "no filter", not
     * "exclude exception spans").
     */
    hasException:
      typeof body["hasException"] === "boolean"
        ? (body["hasException"] as boolean)
        : undefined,
    exceptionScope: parseTraceExceptionScope(body["exceptionScope"]),
    minDurationNano:
      typeof body["minDurationNano"] === "number"
        ? (body["minDurationNano"] as number)
        : undefined,
    maxDurationNano:
      typeof body["maxDurationNano"] === "number"
        ? (body["maxDurationNano"] as number)
        : undefined,
    exactDurationNano:
      typeof body["exactDurationNano"] === "number"
        ? (body["exactDurationNano"] as number)
        : undefined,
    // Inclusive: `duration:>=N`, and a Traces monitor's Takes at least (ms).
    atLeastDurationNano:
      typeof body["atLeastDurationNano"] === "number"
        ? (body["atLeastDurationNano"] as number)
        : undefined,
    atMostDurationNano:
      typeof body["atMostDurationNano"] === "number"
        ? (body["atMostDurationNano"] as number)
        : undefined,
    rootOnly:
      body["rootOnly"] === undefined ? undefined : Boolean(body["rootOnly"]),
    // The explorer's default list: where work enters a service.
    entryOnly:
      body["entryOnly"] === undefined ? undefined : Boolean(body["entryOnly"]),
    attributes: parseAttributeFilterRecord(body["attributes"]),
    attributeSearches: stringRecord("attributeSearches"),
  };
}

// --- Trace Histogram Endpoint ---

router.post(
  "/telemetry/traces/histogram",
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const bucketSizeInMinutes: number =
        (body["bucketSizeInMinutes"] as number) ||
        computeDefaultBucketSize(startTime, endTime);

      const timezone: Timezone | undefined = readHistogramTimezone(body);

      const traceFilters: TraceFilters = scopeTraceFilters(
        {
          ...parseTraceFilterBody(body),
          resourceScopes: await resolveResourceScopesFromBody(
            body,
            databaseProps.tenantId,
          ),
        },
        await TelemetryReadAccess.getScope(Span, databaseProps),
      );

      traceFilters.hashedAddresses = await hashedAddressesOf(
        HashedAddressSignal.Traces,
        databaseProps.tenantId,
        traceFilters,
      );

      const request: TraceHistogramRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        bucketSizeInMinutes,
        timezone,
        ...traceFilters,
      };

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-traces-histogram",
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        keyPayload: request,
        work: async (): Promise<JSONObject> => {
          const buckets: Array<TraceHistogramBucket> =
            await TraceAggregationService.getHistogram(request);

          return {
            buckets: buckets as unknown as JSONObject,
            ...dayBarTimezoneField(bucketSizeInMinutes, timezone),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Trace Health Endpoint ---

/*
 * The trace health read's log filter: the service, when the caller may read
 * its logs, and null when they may not - the report then has no log number,
 * and the card still shows the trace numbers. A caller refused logs outright
 * (a block with no labels) is answered the same way.
 */
async function getTraceHealthLogFilter(
  databaseProps: DatabaseCommonInteractionProps,
  serviceId: ObjectID,
): Promise<TelemetryServiceFilter | null> {
  let logScope: TelemetryReadScope;

  try {
    logScope = await TelemetryReadAccess.getScope(Log, databaseProps);
  } catch (err: unknown) {
    if (err instanceof NotAuthorizedException) {
      return null;
    }

    throw err;
  }

  if (!TelemetryReadScopeUtil.isReadable(logScope, serviceId)) {
    return null;
  }

  return TelemetryReadScopeUtil.toServiceFilter(logScope, [serviceId]);
}

/*
 * How complete one service's traces are: the "Trace health" card at the top
 * of its Traces page (Types/Telemetry/TraceHealth). Guarded, scoped to the
 * project and windowed as the histogram above is: the caller's span read
 * scope narrows the service (one they may not read reads nothing), and the
 * window is the last hour unless the body names one, at most 24 hours wide.
 */
router.post(
  "/telemetry/traces/health",
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};

      const serviceId: ObjectID = readTraceHealthServiceId(body["serviceId"]);

      const healthWindow: TraceHealthWindow = resolveTraceHealthWindow({
        startTime: body["startTime"],
        endTime: body["endTime"],
        now: OneUptimeDate.getCurrentDate(),
      });

      const spanFilter: TelemetryServiceFilter =
        TelemetryReadScopeUtil.toServiceFilter(
          await TelemetryReadAccess.getScope(Span, databaseProps),
          [serviceId],
        );

      const report: TraceHealthReport = await TraceHealthService.getReport({
        projectId: databaseProps.tenantId,
        startTime: healthWindow.startTime,
        endTime: healthWindow.endTime,
        spanFilter: spanFilter,
        logFilter: await getTraceHealthLogFilter(databaseProps, serviceId),
      });

      return Response.sendJsonObjectResponse(
        req,
        res,
        report as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Trace Facets Endpoint ---

router.post(
  "/telemetry/traces/facets",
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const facetKeys: Array<string> = body["facetKeys"]
        ? (body["facetKeys"] as Array<string>)
        : ["primaryEntityId", "statusCode", "kind", "name"];

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const limit: number = (body["limit"] as number) || 500;

      // The resources whose spans the caller may read: counted and listed.
      const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        Span,
        databaseProps,
      );

      const traceFilters: TraceFilters = scopeTraceFilters(
        {
          ...parseTraceFilterBody(body),
          resourceScopes: await resolveResourceScopesFromBody(
            body,
            databaseProps.tenantId,
          ),
        },
        scope,
      );

      traceFilters.hashedAddresses = await hashedAddressesOf(
        HashedAddressSignal.Traces,
        databaseProps.tenantId,
        traceFilters,
      );

      /*
       * Per-facet partial-match filter applied at the Postgres source-of-truth
       * lookup stage. Only consulted for resource facets (primaryEntityId and
       * every ResourceFacetCatalog key — hostId / kubernetesClusterId / ...)
       * — other facets continue to filter client-side over the loaded value
       * list.
       */
      const facetSearchText: Record<string, string> | undefined = body[
        "facetSearchText"
      ]
        ? (body["facetSearchText"] as Record<string, string>)
        : undefined;

      /*
       * Shared window + active filters for both facet-counting paths below:
       * the exact projection-backed GROUP BY (resource facets + statusCode)
       * and the recent-N sample (kind + attribute facets, which have no cheap
       * exact path).
       */
      const multiRequest: TraceMultiFacetRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        facetKeys,
        limit,
        ...traceFilters,
      };

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-traces-facets",
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        keyPayload: {
          projectId: databaseProps.tenantId,
          scope,
          facetSearchText,
          multiRequest,
        },
        shouldCache: hasNoTimedOutFacets,
        work: async (): Promise<JSONObject> => {
          /*
           * Resource facets (primaryEntityId and every ResourceFacetCatalog key)
           * and statusCode are counted with an exact, projection-backed GROUP BY
           * in getResourceFacetCounts(). The recent-N sample below saturates with
           * whichever service is chattiest right now and reports 0 for every other
           * service regardless of its true volume over the window — the "top 1000"
           * symptom. Facets with no projection (kind, attribute keys) have no cheap
           * exact path and stay on the sample.
           */
          const sampledKeys: Array<string> = facetKeys.filter(
            (key: string): boolean => {
              return (
                !ResourceFacetResolver.isResourceFacet(key) &&
                key !== "statusCode" &&
                /*
                 * isRootSpan / isEntrySpan / hasException are counted exactly
                 * below, not sampled.
                 */
                key !== "isRootSpan" &&
                key !== "isEntrySpan" &&
                key !== "hasException"
              );
            },
          );

          /*
           * Resource facets list their Postgres rows FIRST. The exact counts are
           * one shared GROUP BY for statusCode and every resource facet, so it
           * only runs when statusCode is requested or some requested resource
           * facet listed a row to merge counts into — a sidebar whose resource
           * types the project has none of skips the scan entirely. The listing
           * still overlaps the sample / root-span / exception queries.
           */
          const resourceListing: Promise<ListedResourceFacets> =
            ResourceFacetPlanner.listResourceFacets({
              projectId: databaseProps.tenantId!,
              facetKeys,
              facetSearchText,
              limit,
              scope,
            });
          const wantsRootSpan: boolean = facetKeys.includes("isRootSpan");
          const wantsEntrySpan: boolean = facetKeys.includes("isEntrySpan");
          const wantsHasException: boolean = facetKeys.includes("hasException");

          /*
           * The facets a count source could not finish in time: each source
           * still degrades on its own, and the facets it leaves uncounted are
           * named in timedOutFacets (see the log facets endpoint).
           */
          const timedOutFacets: TimedOutFacets = new TimedOutFacets();
          const resourceCountKeys: Array<string> = facetKeys.filter(
            (key: string): boolean => {
              return (
                ResourceFacetResolver.isResourceFacet(key) ||
                key === "statusCode"
              );
            },
          );

          const emptyAccurate: {
            serviceCounts: Map<string, number>;
            statusCounts: Map<string, number>;
          } = {
            serviceCounts: new Map<string, number>(),
            statusCounts: new Map<string, number>(),
          };

          /*
           * Run the independent count queries concurrently. They share no state and
           * were previously awaited one after another, so their latencies added up.
           * Each query keeps its own degrade-to-empty catch.
           */
          const [
            sampledFacets,
            listedResourceFacets,
            accurate,
            rootSpanCounts,
            exceptionCounts,
            entrySpanCounts,
          ]: [
            Record<string, Array<TraceFacetValue>>,
            ListedResourceFacets,
            {
              serviceCounts: Map<string, number>;
              statusCounts: Map<string, number>;
            },
            { rootCount: number; nonRootCount: number } | null,
            {
              withExceptionCount: number;
              withoutExceptionCount: number;
            } | null,
            { entryCount: number; nonEntryCount: number } | null,
          ] = await Promise.all([
            sampledKeys.length > 0
              ? timedOutFacets
                  .watch(sampledKeys, () => {
                    return TraceAggregationService.getFacetValuesFromSample({
                      ...multiRequest,
                      facetKeys: sampledKeys,
                    });
                  })
                  .catch((): Record<string, Array<TraceFacetValue>> => {
                    return Object.fromEntries(
                      sampledKeys.map(
                        (key: string): [string, Array<TraceFacetValue>] => {
                          return [key, []];
                        },
                      ),
                    );
                  })
              : Promise.resolve({} as Record<string, Array<TraceFacetValue>>),
            resourceListing,
            resourceListing.then(
              (
                listed: ListedResourceFacets,
              ): Promise<{
                serviceCounts: Map<string, number>;
                statusCounts: Map<string, number>;
              }> => {
                if (
                  !ResourceFacetPlanner.needsTraceResourceFacetCounts({
                    facetKeys,
                    listed,
                  })
                ) {
                  return Promise.resolve(emptyAccurate);
                }

                /*
                 * A stop leaves uncounted statusCode and the resource facets
                 * that listed rows to merge counts into. A resource facet that
                 * listed nothing answers [] counted or not (the project has none
                 * of that resource), so it is not named: the sidebar would show
                 * an empty type as "Not counted" rather than fold it away.
                 */
                const uncountedOnStop: Array<string> = resourceCountKeys.filter(
                  (key: string): boolean => {
                    return (
                      key === "statusCode" ||
                      ResourceFacetPlanner.hasListedEntities(listed, key)
                    );
                  },
                );

                return timedOutFacets
                  .watch(uncountedOnStop, () => {
                    return TraceAggregationService.getResourceFacetCounts(
                      multiRequest,
                    );
                  })
                  .catch(() => {
                    /*
                     * Degrade gracefully: resource facets still enumerate via
                     * Postgres (count 0), statusCode falls back to empty.
                     */
                    return emptyAccurate;
                  });
              },
            ),
            wantsRootSpan
              ? timedOutFacets
                  .watch("isRootSpan", () => {
                    return TraceAggregationService.getRootSpanCounts(
                      multiRequest,
                    );
                  })
                  .catch(() => {
                    return null;
                  })
              : Promise.resolve(null),
            wantsHasException
              ? timedOutFacets
                  .watch("hasException", () => {
                    return TraceAggregationService.getHasExceptionCounts(
                      multiRequest,
                    );
                  })
                  .catch(() => {
                    return null;
                  })
              : Promise.resolve(null),
            wantsEntrySpan
              ? timedOutFacets
                  .watch("isEntrySpan", () => {
                    return TraceAggregationService.getEntrySpanCounts(
                      multiRequest,
                    );
                  })
                  .catch(() => {
                    return null;
                  })
              : Promise.resolve(null),
          ]);

          const facets: Record<string, Array<TraceFacetValue>> = sampledFacets;
          const serviceCounts: Map<string, number> = accurate.serviceCounts;
          const statusCounts: Map<string, number> = accurate.statusCounts;

          if (facetKeys.includes("statusCode")) {
            facets["statusCode"] = Array.from(statusCounts.entries())
              .map(([value, count]: [string, number]): TraceFacetValue => {
                return { value, count };
              })
              .sort((a: TraceFacetValue, b: TraceFacetValue): number => {
                return b.count - a.count;
              })
              .slice(0, limit);
          }

          /*
           * Span-type facet: exact root vs non-root counts off the projection,
           * computed ignoring rootOnly and entryOnly so both buckets survive (see
           * getRootSpanCounts). Backs the "Span Type" sidebar's Root spans and,
           * added up, All spans.
           */
          if (wantsRootSpan) {
            facets["isRootSpan"] = rootSpanCounts
              ? [
                  { value: "true", count: rootSpanCounts.rootCount },
                  { value: "false", count: rootSpanCounts.nonRootCount },
                ]
              : [];
          }

          /*
           * Entry spans (a root, or a SERVER / CONSUMER span): exact counts over
           * the same rows as the root-span counts (see getEntrySpanCounts),
           * backing the Span Type facet's default choice.
           */
          if (wantsEntrySpan) {
            facets["isEntrySpan"] = entrySpanCounts
              ? [
                  { value: "true", count: entrySpanCounts.entryCount },
                  { value: "false", count: entrySpanCounts.nonEntryCount },
                ]
              : [];
          }

          /*
           * Has-exception facet: exact counts (exception spans are rare and the
           * recent-N sample would under-report or miss them — see
           * getHasExceptionCounts).
           */
          if (wantsHasException) {
            facets["hasException"] = exceptionCounts
              ? [
                  { value: "true", count: exceptionCounts.withExceptionCount },
                  {
                    value: "false",
                    count: exceptionCounts.withoutExceptionCount,
                  },
                ]
              : [];
          }

          /*
           * Resource facets answer with the Postgres source-of-truth list
           * (filtered by facetSearchText and enriched with displayName). Every
           * resource facet shares the same exact primaryEntityId -> count map;
           * resource ids are globally unique, so each facet only ever resolves its own
           * entities. Entities with no telemetry in the window surface with count
           * 0 instead of being hidden, and the search box can find resources
           * beyond the loaded subset. A facet that listed nothing answers [].
           */
          const resourceFacets: Record<
            string,
            Array<TraceFacetValue>
          > = ResourceFacetPlanner.mergeResourceFacetCounts({
            facetKeys,
            listed: listedResourceFacets,
            countsFor: (): Map<string, number> => {
              return serviceCounts;
            },
            scope,
          });

          for (const key of Object.keys(resourceFacets)) {
            facets[key] = resourceFacets[key] || [];
          }

          return {
            facets: facets as unknown as JSONObject,
            timedOutFacets: timedOutFacets.toArray(),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Trace Analytics Endpoint ---

router.post(
  "/telemetry/traces/analytics",
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const chartType: TraceAnalyticsChartType =
        (body["chartType"] as TraceAnalyticsChartType) || "timeseries";

      if (!["timeseries", "toplist", "table"].includes(chartType)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid chartType"),
        );
      }

      const metric: string = (body["metric"] as string) || "count";

      if (!TraceAggregationService.isValidAnalyticsMetric(metric)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid metric"),
        );
      }

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const rawBucketSize: number = Number(body["bucketSizeInMinutes"]);
      const bucketSizeInMinutes: number =
        Number.isFinite(rawBucketSize) && rawBucketSize >= 1
          ? Math.trunc(rawBucketSize)
          : computeDefaultBucketSize(startTime, endTime);

      const timezone: Timezone | undefined = readHistogramTimezone(body);

      const groupBy: Array<string> | undefined = Array.isArray(body["groupBy"])
        ? (body["groupBy"] as Array<unknown>).filter(
            (v: unknown): v is string => {
              return typeof v === "string" && v.length > 0;
            },
          )
        : undefined;

      /*
       * Clamp to a sane integer range — `limit` flows into LIMIT and the
       * timeseries series cap, so negative/fractional values would 500 in
       * ClickHouse and huge values would explode the result set. Numeric
       * strings are accepted (dashboard widget arguments are stored as
       * strings).
       */
      const rawLimit: number = Number(body["limit"]);
      const limit: number | undefined = Number.isFinite(rawLimit)
        ? Math.min(Math.max(Math.trunc(rawLimit), 1), 1000)
        : undefined;

      const traceFilters: TraceFilters = scopeTraceFilters(
        {
          ...parseTraceFilterBody(body),
          resourceScopes: await resolveResourceScopesFromBody(
            body,
            databaseProps.tenantId,
          ),
        },
        await TelemetryReadAccess.getScope(Span, databaseProps),
      );

      traceFilters.hashedAddresses = await hashedAddressesOf(
        HashedAddressSignal.Traces,
        databaseProps.tenantId,
        traceFilters,
      );

      /*
       * A table's order (the dashboard Trace Table's sortable headers): a
       * column from the fixed list, else none - the busiest groups first.
       */
      const requestedTableSort: JSONObject | undefined =
        body["tableSort"] &&
        typeof body["tableSort"] === "object" &&
        !Array.isArray(body["tableSort"])
          ? (body["tableSort"] as JSONObject)
          : undefined;

      const tableSort: TraceAnalyticsTableSort | null =
        parseTraceAnalyticsTableSort(
          requestedTableSort?.["column"],
          requestedTableSort?.["direction"],
        );

      const request: TraceAnalyticsRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        bucketSizeInMinutes,
        timezone,
        chartType,
        metric,
        groupBy,
        limit,
        ...(tableSort ? { tableSort } : {}),
        ...traceFilters,
      };

      /*
       * Kept for the window's snapped slot, as the histograms are (#12265):
       * a dashboard's Trace Chart and Trace Table widgets read this on every
       * refresh tick for every viewer, and a service's, a cloud app's or a
       * RUM app's overview for everyone who opens it. The key is the request
       * after read-access scoping, resource scopes and hashed addresses, so
       * a reader with a narrower scope gets a key of their own. A read that
       * runs out of time throws (INTERACTIVE_READ_TIME_LIMIT) rather than
       * answer part of the window, so nothing partial is kept.
       */
      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: `telemetry-traces-analytics-${chartType}`,
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        keyPayload: request,
        work: async (): Promise<JSONObject> => {
          if (chartType === "timeseries") {
            const data: Array<TraceAnalyticsTimeseriesRow> =
              await TraceAggregationService.getAnalyticsTimeseries(request);

            return {
              data: data as unknown as JSONObject,
              ...dayBarTimezoneField(bucketSizeInMinutes, timezone),
            };
          }

          if (chartType === "toplist") {
            const data: Array<TraceAnalyticsTopItem> =
              await TraceAggregationService.getAnalyticsTopList(request);

            return { data: data as unknown as JSONObject };
          }

          const data: Array<TraceAnalyticsTableRow> =
            await TraceAggregationService.getAnalyticsTable(request);

          return { data: data as unknown as JSONObject };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * How many sessions the spans of a scope belong to in a window, and how
 * many spans were read (TraceAggregationService.getSessionCount): a mobile
 * RUM application's Sessions tile, and the sessions its crash-free share is
 * of (#9588). With `countInstalls: true`, the installs too, for its
 * crash-free installs (#9716). The same filters, read access and service
 * scope as the analytics above.
 */
router.post(
  "/telemetry/traces/session-count",
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "A session count needs a project: send its ID in the tenantid header.",
          ),
        );
      }

      const body: JSONObject = req.body as JSONObject;
      const now: Date = OneUptimeDate.getCurrentDate();

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(now, -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : now;

      const traceFilters: TraceFilters = scopeTraceFilters(
        {
          ...parseTraceFilterBody(body),
          resourceScopes: await resolveResourceScopesFromBody(
            body,
            databaseProps.tenantId,
          ),
        },
        await TelemetryReadAccess.getScope(Span, databaseProps),
      );

      traceFilters.hashedAddresses = await hashedAddressesOf(
        HashedAddressSignal.Traces,
        databaseProps.tenantId,
        traceFilters,
      );

      const result: TraceSessionCountResult =
        await TraceAggregationService.getSessionCount({
          projectId: databaseProps.tenantId,
          startTime,
          endTime,
          ...traceFilters,
          countInstalls: body["countInstalls"] === true,
        });

      return Response.sendJsonObjectResponse(req, res, {
        sessions: result.sessions,
        spans: result.spans,
        ...(result.installs !== undefined ? { installs: result.installs } : {}),
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- AI / LLM Conversations ---

/*
 * A date from a request body, or the fallback when it is missing or not a
 * date. Never throws: a bad date is the caller's to fix, and the route
 * answers with the window it used.
 */
function readBodyDate(value: unknown, fallback: Date): Date {
  if (typeof value !== "string" || value.trim().length === 0) {
    return fallback;
  }

  const parsed: Date = new Date(value);

  return Number.isNaN(parsed.getTime()) ? fallback : parsed;
}

function readBodyServiceIds(value: unknown): Array<ObjectID> | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }

  const ids: Array<ObjectID> = value
    .filter((id: unknown): id is string => {
      return typeof id === "string" && ObjectID.isValidUUID(id);
    })
    .map((id: string): ObjectID => {
      return new ObjectID(id);
    });

  return ids.length > 0 ? ids : undefined;
}

function clampInteger(
  value: unknown,
  fallback: number,
  min: number,
  max: number,
): number {
  const parsed: number = Number(value);

  if (!Number.isFinite(parsed)) {
    return fallback;
  }

  return Math.min(Math.max(Math.trunc(parsed), min), max);
}

/*
 * What the caller may read of logs, for the prompts and answers an app sends
 * as GenAI log events (LlmConversationService reads them for the answers
 * whose spans lack them): the same rows the Logs page shows them. null when
 * they may read none - refused logs outright (a block with no labels), or
 * granted no app's logs.
 */
async function getConversationLogScope(
  databaseProps: DatabaseCommonInteractionProps,
): Promise<TelemetryReadScope | null> {
  let logScope: TelemetryReadScope;

  try {
    logScope = await TelemetryReadAccess.getScope(Log, databaseProps);
  } catch (err: unknown) {
    if (err instanceof NotAuthorizedException) {
      return null;
    }

    throw err;
  }

  const readableIds: Array<string> | null =
    TelemetryReadScopeUtil.getReadableIds(logScope);

  return readableIds !== null && readableIds.length === 0 ? null : logScope;
}

/*
 * The AI conversations of a time range: calls grouped by conversation id
 * (or by trace when none was sent), one row each, with the summary and the
 * per-issue counts the page shows above them. Same read access as the
 * traces the calls are; the caller's service scope narrows the read. A row
 * whose spans recorded no question takes its title from its first call's
 * GenAI log events, when the caller may read that app's logs.
 */
router.post(
  LLM_CONVERSATIONS_ROUTE,
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};

      const endTime: Date = readBodyDate(
        body["endTime"],
        OneUptimeDate.getCurrentDate(),
      );
      const startTime: Date = readBodyDate(
        body["startTime"],
        OneUptimeDate.addRemoveDurationInDays(endTime, -7),
      );

      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must be before endTime"),
        );
      }

      const [serviceFilter, logScope] = await Promise.all([
        TelemetryReadAccess.getServiceFilter({
          modelType: Span,
          props: databaseProps,
          requested: readBodyServiceIds(body["serviceIds"]),
        }),
        getConversationLogScope(databaseProps),
      ]);

      const result: LlmConversationListResponse =
        await LlmConversationService.listConversations({
          projectId: databaseProps.tenantId,
          startTime: startTime,
          endTime: endTime,
          serviceIds: serviceFilter.serviceIds,
          excludedServiceIds: serviceFilter.excludedServiceIds,
          logScope: logScope,
          model: readFilterText(body["model"]),
          person: readFilterText(body["person"]),
          search: readFilterText(body["search"]),
          issue: readConversationIssueFilter(body["issue"]),
          sort: readConversationSort(body["sort"]),
          limit: clampInteger(
            body["limit"],
            LLM_CONVERSATION_PAGE_SIZE,
            1,
            LLM_CONVERSATION_MAX_PAGE_SIZE,
          ),
          skip: clampInteger(body["skip"], 0, 0, 100_000),
          includeSummary: body["includeSummary"] === true,
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        result as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * One conversation as a transcript. The time hint (the list row's first and
 * last call) keeps the read on the partitions that hold it; without one the
 * last 30 days are read. Prompts and answers an app sent as GenAI log
 * events are read from the logs the caller may read; the answer says
 * whether they were (logEvents).
 */
router.post(
  LLM_CONVERSATION_ROUTE,
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};
      const key: LlmConversationKey | null = LlmConversationKeyUtil.decode(
        body["key"],
      );

      if (!key) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("This is not a conversation."),
        );
      }

      const now: Date = OneUptimeDate.getCurrentDate();
      const hintStart: Date | null =
        typeof body["startTime"] === "string"
          ? readBodyDate(body["startTime"], now)
          : null;
      const hintEnd: Date | null =
        typeof body["endTime"] === "string"
          ? readBodyDate(body["endTime"], now)
          : null;

      const startTime: Date = hintStart
        ? new Date(hintStart.getTime() - LLM_CONVERSATION_HINT_PADDING_MS)
        : new Date(now.getTime() - LLM_CONVERSATION_DEFAULT_LOOKBACK_MS);
      const endTime: Date = hintEnd
        ? new Date(
            Math.min(
              hintEnd.getTime() + LLM_CONVERSATION_HINT_PADDING_MS,
              now.getTime() + LLM_CONVERSATION_HINT_PADDING_MS,
            ),
          )
        : now;

      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must be before endTime"),
        );
      }

      const [serviceFilter, logScope] = await Promise.all([
        TelemetryReadAccess.getServiceFilter({
          modelType: Span,
          props: databaseProps,
        }),
        getConversationLogScope(databaseProps),
      ]);

      const detail: LlmConversationDetail =
        await LlmConversationService.getConversation({
          projectId: databaseProps.tenantId,
          key: key,
          startTime: startTime,
          endTime: endTime,
          serviceIds: serviceFilter.serviceIds,
          excludedServiceIds: serviceFilter.excludedServiceIds,
          logScope: logScope,
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        detail as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * What an AI / LLM monitor would see right now, for its form's preview:
 * the answers in the step's window and how many were bad, counted exactly
 * as the monitor's check counts them (LlmConversationService.countAnswers).
 * The step's apps are narrowed to what the caller may read.
 */
router.post(
  LLM_ANSWER_STATS_ROUTE,
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};
      const step: MonitorStepLlmMonitor =
        MonitorStepLlmMonitorUtil.fromJSON(body);
      const rule: LlmBadAnswerRule =
        MonitorStepLlmMonitorUtil.getBadAnswerRule(step);
      const window: InBetween<Date> = MonitorStepLlmMonitorUtil.getWindow(step);

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Span,
          props: databaseProps,
          requested:
            step.telemetryServiceIds.length > 0
              ? step.telemetryServiceIds
              : undefined,
        });

      const counts: LlmAnswerCounts = await LlmConversationService.countAnswers(
        {
          projectId: databaseProps.tenantId,
          startTime: window.startValue,
          endTime: window.endValue,
          includesEnd: window.includesEnd,
          serviceIds: serviceFilter.serviceIds,
          excludedServiceIds: serviceFilter.excludedServiceIds,
          issues: rule.issues,
          slowAnswerMs: rule.slowAnswerMs,
          model: step.model || undefined,
        },
      );

      const response: LlmAnswerStatsResponse = {
        answerCount: counts.answerCount,
        badAnswerCount: counts.badAnswerCount,
        badAnswerPercent: LlmMonitorResponseUtil.getBadAnswerPercent(counts),
        startTime: window.startValue.toISOString(),
        endTime: window.endValue.toISOString(),
      };

      return Response.sendJsonObjectResponse(
        req,
        res,
        response as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * What the GenAI metrics of a range add up to - tokens and cost, in total
 * or by person, team, model, provider or service - counted the way a
 * counter counts, resets included (LlmMetricUsageReader). The Usage tab
 * reads LLM_USAGE_ROUTE below, which counts these beside the AI calls;
 * this route stays for the callers that read the metrics alone. Same read
 * access as the metrics model; the caller's service scope narrows the read.
 */
router.post(
  LLM_METRIC_USAGE_ROUTE,
  ...requireMetricReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};
      const endTime: Date = readBodyDate(
        body["endTime"],
        OneUptimeDate.getCurrentDate(),
      );
      const startTime: Date = readBodyDate(
        body["startTime"],
        OneUptimeDate.addRemoveDurationInDays(endTime, -7),
      );

      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must be before endTime"),
        );
      }

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Metric,
          props: databaseProps,
        });

      const usage: LlmMetricUsageResponse = await LlmMetricUsageReader.read({
        projectId: databaseProps.tenantId,
        startTime: startTime,
        endTime: endTime,
        dimension: readLlmMetricUsageDimension(body["dimension"]),
        serviceIds: serviceFilter.serviceIds,
        excludedServiceIds: serviceFilter.excludedServiceIds,
      });

      return Response.sendJsonObjectResponse(
        req,
        res,
        usage as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * What a range's AI usage adds up to - calls, tokens and cost, in total and
 * by person, team, model, provider or service - for the Usage tab
 * (LlmUsageReader): the AI calls (spans), each model call counted once, and
 * the usage metrics, each service counted from the signal it sends. Same
 * read access as the AI calls; the usage metrics are read only when the
 * caller may read metrics (else the answer says they were left out), each
 * signal narrowed to the caller's services.
 */
router.post(
  LLM_USAGE_ROUTE,
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};
      const endTime: Date = readBodyDate(
        body["endTime"],
        OneUptimeDate.getCurrentDate(),
      );
      const startTime: Date = readBodyDate(
        body["startTime"],
        OneUptimeDate.addRemoveDurationInDays(endTime, -7),
      );

      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must be before endTime"),
        );
      }

      const spanFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Span,
          props: databaseProps,
        });

      /*
       * Metrics the caller may not read are left out, and the answer says
       * so. Any other failure fails the read: a lookup that broke is never
       * told to the reader as their role.
       */
      let metricFilter: TelemetryServiceFilter | null = null;

      try {
        metricFilter = await TelemetryReadAccess.getServiceFilter({
          modelType: Metric,
          props: databaseProps,
        });
      } catch (err: unknown) {
        if (!(err instanceof NotAuthorizedException)) {
          throw err;
        }

        metricFilter = null;
      }

      const usage: LlmUsageResponse = await LlmUsageReader.read({
        projectId: databaseProps.tenantId,
        startTime: startTime,
        endTime: endTime,
        dimension: readLlmUsageDimension(body["dimension"]),
        serviceIds: spanFilter.serviceIds,
        excludedServiceIds: spanFilter.excludedServiceIds,
        metricFilter: metricFilter,
      });

      return Response.sendJsonObjectResponse(
        req,
        res,
        usage as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * The AI / LLM setup check: what the project's AI is sending, way by way -
 * the apps' AI calls (and whether their prompts were recorded), coding
 * tools' metrics, provider accounts and company AI tools - for the empty
 * Conversations and Calls views and the Connect page (LlmSetupCheckApi).
 * Same read access as the AI calls (spans); the metrics and logs parts are
 * read only when the caller may read those, each narrowed to the caller's
 * services, and the connections with the caller's own permissions.
 */
router.post(
  LLM_SETUP_CHECK_ROUTE,
  ...requireTraceReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};
      const now: Date = OneUptimeDate.getCurrentDate();
      const windowEnd: Date | null =
        typeof body["endTime"] === "string"
          ? readBodyDate(body["endTime"], now)
          : null;
      const windowStart: Date | null =
        typeof body["startTime"] === "string" && windowEnd
          ? readBodyDate(body["startTime"], windowEnd)
          : null;

      if (
        windowStart &&
        windowEnd &&
        windowStart.getTime() > windowEnd.getTime()
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must be before endTime"),
        );
      }

      const spanFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Span,
          props: databaseProps,
        });

      // A signal the caller may not read is left out of the check.
      const filterOrNull: (
        modelType: typeof Metric | typeof Log,
      ) => Promise<TelemetryServiceFilter | null> = async (
        modelType: typeof Metric | typeof Log,
      ): Promise<TelemetryServiceFilter | null> => {
        try {
          return await TelemetryReadAccess.getServiceFilter({
            modelType: modelType,
            props: databaseProps,
          });
        } catch {
          return null;
        }
      };

      const [metricFilter, logFilter] = await Promise.all([
        filterOrNull(Metric),
        filterOrNull(Log),
      ]);

      const check: LlmSetupCheckResponse = await LlmSetupCheckReader.read({
        projectId: databaseProps.tenantId,
        now: now,
        windowStart: windowStart && windowEnd ? windowStart : undefined,
        windowEnd: windowStart && windowEnd ? windowEnd : undefined,
        serviceIds: spanFilter.serviceIds,
        excludedServiceIds: spanFilter.excludedServiceIds,
        metricFilter: metricFilter,
        logFilter: logFilter,
        props: databaseProps,
      });

      return Response.sendJsonObjectResponse(
        req,
        res,
        check as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Exception Histogram Endpoint ---

router.post(
  "/telemetry/exceptions/histogram",
  ...requireExceptionReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -24);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const bucketSizeInMinutes: number =
        (body["bucketSizeInMinutes"] as number) ||
        computeDefaultBucketSize(startTime, endTime);

      const timezone: Timezone | undefined = readHistogramTimezone(body);

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const exceptionTypes: Array<string> | undefined = body["exceptionTypes"]
        ? (body["exceptionTypes"] as Array<string>)
        : undefined;

      const environments: Array<string> | undefined = body["environments"]
        ? (body["environments"] as Array<string>)
        : undefined;

      const fingerprints: Array<string> | undefined = body["fingerprints"]
        ? (body["fingerprints"] as Array<string>)
        : undefined;

      const traceIds: Array<string> | undefined = body["traceIds"]
        ? (body["traceIds"] as Array<string>)
        : undefined;

      const escaped: boolean | undefined =
        body["escaped"] === undefined ? undefined : Boolean(body["escaped"]);

      const messageSearchText: string | undefined = body["messageSearchText"]
        ? (body["messageSearchText"] as string)
        : undefined;

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: ExceptionInstance,
          props: databaseProps,
          requested: serviceIds,
          excluded: readExcludedServiceIds(body),
        });

      const request: ExceptionHistogramRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        bucketSizeInMinutes,
        timezone,
        ...serviceFilter,
        exceptionTypes,
        environments,
        excludedExceptionTypes: readStringListField(
          body,
          "excludedExceptionTypes",
        ),
        excludedEnvironments: readStringListField(body, "excludedEnvironments"),
        fingerprints,
        traceIds,
        escaped,
        messageSearchText,
        hashedAddresses: await hashedAddressesOf(
          HashedAddressSignal.Exceptions,
          databaseProps.tenantId,
          { messageSearchText },
        ),
      };

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-exceptions-histogram",
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        keyPayload: request,
        work: async (): Promise<JSONObject> => {
          const buckets: Array<ExceptionHistogramBucket> =
            await ExceptionAggregationService.getHistogram(request);

          return {
            buckets: buckets as unknown as JSONObject,
            ...dayBarTimezoneField(bucketSizeInMinutes, timezone),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * How many sessions the matching exceptions happened in, and how many
 * occurrences matched (ExceptionAggregationService.getSessionCount): the
 * sessions a mobile app's crashes ended, for its crash-free share (#9588).
 * With `countInstalls: true`, the installs they happened on too, and how
 * many occurrences named theirs (#9716). The histogram's filters, read
 * access and service scope.
 */
router.post(
  "/telemetry/exceptions/session-count",
  ...requireExceptionReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "A session count needs a project: send its ID in the tenantid header.",
          ),
        );
      }

      const body: JSONObject = req.body as JSONObject;
      const now: Date = OneUptimeDate.getCurrentDate();

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(now, -24);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : now;

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: ExceptionInstance,
          props: databaseProps,
          requested: serviceIds,
          excluded: readExcludedServiceIds(body),
        });

      const result: ExceptionSessionCountResult =
        await ExceptionAggregationService.getSessionCount({
          projectId: databaseProps.tenantId,
          startTime,
          endTime,
          ...serviceFilter,
          exceptionTypes: readStringListField(body, "exceptionTypes"),
          excludedExceptionTypes: readStringListField(
            body,
            "excludedExceptionTypes",
          ),
          environments: readStringListField(body, "environments"),
          excludedEnvironments: readStringListField(
            body,
            "excludedEnvironments",
          ),
          escaped:
            body["escaped"] === undefined
              ? undefined
              : Boolean(body["escaped"]),
          countInstalls: body["countInstalls"] === true,
        });

      return Response.sendJsonObjectResponse(req, res, {
        sessions: result.sessions,
        occurrences: result.occurrences,
        ...(result.installs !== undefined
          ? {
              installs: result.installs,
              occurrencesWithInstall: result.occurrencesWithInstall || 0,
            }
          : {}),
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Exception Facets Endpoint ---

router.post(
  "/telemetry/exceptions/facets",
  ...requireExceptionReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const facetKeys: Array<string> = body["facetKeys"]
        ? (body["facetKeys"] as Array<string>)
        : [
            "primaryEntityId",
            ...RESOURCE_FACET_CATALOG_KEYS,
            "exceptionType",
            "environment",
          ];

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -24);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const limit: number = (body["limit"] as number) || 500;

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const exceptionTypes: Array<string> | undefined = body["exceptionTypes"]
        ? (body["exceptionTypes"] as Array<string>)
        : undefined;

      const environments: Array<string> | undefined = body["environments"]
        ? (body["environments"] as Array<string>)
        : undefined;

      const fingerprints: Array<string> | undefined = body["fingerprints"]
        ? (body["fingerprints"] as Array<string>)
        : undefined;

      const traceIds: Array<string> | undefined = body["traceIds"]
        ? (body["traceIds"] as Array<string>)
        : undefined;

      const escaped: boolean | undefined =
        body["escaped"] === undefined ? undefined : Boolean(body["escaped"]);

      const messageSearchText: string | undefined = body["messageSearchText"]
        ? (body["messageSearchText"] as string)
        : undefined;

      /*
       * Per-facet partial-match filter applied at the Postgres source-of-truth
       * lookup stage. Only consulted for resource facets — other facets
       * continue to filter client-side over the loaded value list.
       */
      const facetSearchText: Record<string, string> | undefined = body[
        "facetSearchText"
      ]
        ? (body["facetSearchText"] as Record<string, string>)
        : undefined;

      const projectId: ObjectID = databaseProps.tenantId;

      // The resources whose exceptions the caller may read: counted and listed.
      const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        ExceptionInstance,
        databaseProps,
      );
      const serviceFilter: TelemetryServiceFilter =
        TelemetryReadScopeUtil.toServiceFilter(
          scope,
          serviceIds,
          readExcludedServiceIds(body),
        );
      const excludedExceptionTypes: Array<string> | undefined =
        readStringListField(body, "excludedExceptionTypes");
      const excludedEnvironments: Array<string> | undefined =
        readStringListField(body, "excludedEnvironments");

      /*
       * Per-facet ClickHouse query in parallel; per-facet errors degrade
       * gracefully to [] so a slow / failing facet can't block the others.
       * Resource facets answer with the Postgres source-of-truth list
       * (filtered by facetSearchText, enriched with displayName), listed
       * first so a type with no rows skips its count query. Two or more
       * that listed rows - Services and each resource type - share ONE
       * count (#12274): every type's exceptions lie all through the window,
       * so a count per type read the window again for each. Same flow as
       * the log facets endpoint, timedOutFacets included.
       */
      const exceptionHashedAddresses: HashedAddressTokens | undefined =
        await hashedAddressesOf(HashedAddressSignal.Exceptions, projectId, {
          messageSearchText,
        });

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-exceptions-facets",
        projectId,
        startTime,
        endTime,
        keyPayload: {
          projectId,
          scope,
          serviceFilter,
          facetKeys,
          facetSearchText,
          limit,
          startTime,
          endTime,
          exceptionTypes,
          environments,
          excludedExceptionTypes,
          excludedEnvironments,
          fingerprints,
          traceIds,
          escaped,
          messageSearchText,
          exceptionHashedAddresses,
        },
        shouldCache: hasNoTimedOutFacets,
        work: async (): Promise<JSONObject> => {
          const timedOutFacets: TimedOutFacets = new TimedOutFacets();

          // What every count reads: the window, scope and filters.
          const counted: Omit<ExceptionFacetRequest, "facetKey"> = {
            projectId,
            startTime,
            endTime,
            limit,
            ...serviceFilter,
            exceptionTypes,
            environments,
            excludedExceptionTypes,
            excludedEnvironments,
            fingerprints,
            traceIds,
            escaped,
            messageSearchText,
            hashedAddresses: exceptionHashedAddresses,
          };

          const facets: Record<
            string,
            Array<ExceptionFacetValue>
          > = await ResourceFacetPlanner.countPerFacet({
            projectId,
            facetKeys,
            facetSearchText,
            limit,
            scope,
            countFacet: (
              facetKey: string,
            ): Promise<Array<ExceptionFacetValue>> => {
              const request: ExceptionFacetRequest = { ...counted, facetKey };
              return timedOutFacets.watch(facetKey, () => {
                return ExceptionAggregationService.getFacetValues(request);
              });
            },
            /*
             * One read for every resource facet that listed rows: a stop at
             * the time limit leaves each of them uncounted, and names each.
             */
            countResourceFacets: (
              resourceFacetKeys: Array<string>,
            ): Promise<Record<string, Array<ExceptionFacetValue>>> => {
              const request: ExceptionResourceFacetsRequest = {
                ...counted,
                facetKeys: resourceFacetKeys,
              };
              return timedOutFacets.watch(resourceFacetKeys, () => {
                return ExceptionAggregationService.getResourceFacetValues(
                  request,
                );
              });
            },
          });

          return {
            facets: facets as unknown as JSONObject,
            timedOutFacets: timedOutFacets.toArray(),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Metric Facets Endpoint ---

router.post(
  "/telemetry/metrics/facets",
  ...requireMetricReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const facetKeys: Array<string> = body["facetKeys"]
        ? (body["facetKeys"] as Array<string>)
        : ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS];

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const limit: number = (body["limit"] as number) || 500;

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const metricNames: Array<string> | undefined = body["metricNames"]
        ? (body["metricNames"] as Array<string>)
        : undefined;

      const attributes: MetricAttributeFilters | undefined =
        parseAttributeFilterRecord(body["attributes"]);

      const facetSearchText: Record<string, string> | undefined = body[
        "facetSearchText"
      ]
        ? (body["facetSearchText"] as Record<string, string>)
        : undefined;

      const projectId: ObjectID = databaseProps.tenantId;

      // The resources whose metrics the caller may read: counted and listed.
      const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        Metric,
        databaseProps,
      );
      const serviceFilter: TelemetryServiceFilter =
        TelemetryReadScopeUtil.toServiceFilter(
          scope,
          serviceIds,
          readExcludedServiceIds(body),
        );

      /*
       * Per-facet ClickHouse GROUP BY in parallel; per-facet errors degrade
       * to [] so a slow facet doesn't block the rest. Resource facets answer
       * with the Postgres source-of-truth list (filtered by facetSearchText,
       * enriched with displayName), listed first so a type with no rows
       * skips its count query. Same flow as the log / exception facets
       * endpoints, timedOutFacets included.
       */
      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-metrics-facets",
        projectId,
        startTime,
        endTime,
        keyPayload: {
          projectId,
          scope,
          serviceFilter,
          facetKeys,
          facetSearchText,
          limit,
          startTime,
          endTime,
          metricNames,
          attributes,
        },
        shouldCache: hasNoTimedOutFacets,
        work: async (): Promise<JSONObject> => {
          const timedOutFacets: TimedOutFacets = new TimedOutFacets();

          const facets: Record<
            string,
            Array<MetricFacetValue>
          > = await ResourceFacetPlanner.countPerFacet({
            projectId,
            facetKeys,
            facetSearchText,
            limit,
            scope,
            countFacet: (
              facetKey: string,
            ): Promise<Array<MetricFacetValue>> => {
              const request: MetricFacetRequest = {
                projectId,
                startTime,
                endTime,
                facetKey,
                limit,
                ...serviceFilter,
                metricNames,
                attributes,
              };
              return timedOutFacets.watch(facetKey, () => {
                return MetricAggregationService.getFacetValues(request);
              });
            },
          });

          return {
            facets: facets as unknown as JSONObject,
            timedOutFacets: timedOutFacets.toArray(),
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Metric Exemplar Availability Endpoint ---

router.post(
  "/telemetry/metrics/has-exemplars",
  ...requireMetricReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID."),
        );
      }

      const body: JSONObject = req.body as JSONObject;
      const rawMetricNames: unknown = body["metricNames"];
      const metricNames: Array<string> = Array.isArray(rawMetricNames)
        ? rawMetricNames.filter((name: unknown): name is string => {
            return typeof name === "string" && name.trim().length > 0;
          })
        : [];

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const serviceIds: Array<ObjectID> | undefined = Array.isArray(
        body["serviceIds"],
      )
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        Metric,
        databaseProps,
      );
      const serviceFilter: TelemetryServiceFilter =
        TelemetryReadScopeUtil.toServiceFilter(
          scope,
          serviceIds,
          readExcludedServiceIds(body),
        );

      const hasExemplars: Record<string, boolean> =
        await MetricService.checkMetricsHaveExemplars({
          projectId: databaseProps.tenantId,
          metricNames,
          startTime,
          endTime,
          serviceFilter,
        });

      return Response.sendJsonObjectResponse(req, res, {
        hasExemplars: hasExemplars as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Metrics For Trace (reverse exemplar lookup) Endpoint ---

router.post(
  "/telemetry/metrics/for-trace",
  ...requireMetricReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const traceId: string | undefined =
        body["traceId"] && typeof body["traceId"] === "string"
          ? (body["traceId"] as string)
          : undefined;

      if (!traceId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("traceId is required"),
        );
      }

      const spanIds: Array<string> | undefined = Array.isArray(body["spanIds"])
        ? (body["spanIds"] as Array<string>).filter(
            (s: unknown): s is string => {
              return typeof s === "string" && s.length > 0;
            },
          )
        : undefined;

      const limit: number | undefined =
        typeof body["limit"] === "number"
          ? (body["limit"] as number)
          : undefined;

      const parseOptionalDate: (value: unknown) => Date | undefined = (
        value: unknown,
      ): Date | undefined => {
        if (typeof value !== "string" || !value.trim()) {
          return undefined;
        }
        const parsed: Date = OneUptimeDate.fromString(value);
        return isNaN(parsed.getTime()) ? undefined : parsed;
      };

      const startTime: Date | undefined = parseOptionalDate(body["startTime"]);
      const endTime: Date | undefined = parseOptionalDate(body["endTime"]);

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Metric,
          props: databaseProps,
        });

      const items: Array<MetricForTraceItem> =
        await MetricAggregationService.getMetricsForTrace({
          projectId: databaseProps.tenantId,
          traceId,
          ...(spanIds !== undefined && spanIds.length > 0 && { spanIds }),
          ...(startTime !== undefined && { startTime }),
          ...(endTime !== undefined && { endTime }),
          ...(limit !== undefined && { limit }),
          ...serviceFilter,
        });

      return Response.sendJsonObjectResponse(req, res, {
        items: items as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Log Analytics Endpoint ---

router.post(
  "/telemetry/logs/analytics",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const chartType: AnalyticsChartType =
        (body["chartType"] as AnalyticsChartType) || "timeseries";

      if (!["timeseries", "toplist", "table"].includes(chartType)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid chartType"),
        );
      }

      const aggregation: AnalyticsAggregation =
        (body["aggregation"] as AnalyticsAggregation) || "count";

      if (!ANALYTICS_AGGREGATIONS.includes(aggregation)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid aggregation"),
        );
      }

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      /*
       * Whole minutes, at least one, as the trace analytics read them: a
       * bucket of "abc" or 0 minutes compiled to an interval ClickHouse
       * refuses, and a fraction of a minute to more buckets - each holding
       * a percentile's state - than any chart draws.
       */
      const rawBucketSize: number = Number(body["bucketSizeInMinutes"]);
      const bucketSizeInMinutes: number =
        Number.isFinite(rawBucketSize) && rawBucketSize >= 1
          ? Math.trunc(rawBucketSize)
          : computeDefaultBucketSize(startTime, endTime);

      const timezone: Timezone | undefined = readHistogramTimezone(body);

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const severityTexts: Array<string> | undefined = body["severityTexts"]
        ? (body["severityTexts"] as Array<string>)
        : undefined;

      const bodySearchText: string | undefined = body["bodySearchText"]
        ? (body["bodySearchText"] as string)
        : undefined;

      const traceIds: Array<string> | undefined = body["traceIds"]
        ? (body["traceIds"] as Array<string>)
        : undefined;

      const spanIds: Array<string> | undefined = body["spanIds"]
        ? (body["spanIds"] as Array<string>)
        : undefined;

      const sessionIds: Array<string> | undefined = body["sessionIds"]
        ? (body["sessionIds"] as Array<string>)
        : undefined;

      const groupBy: Array<string> | undefined = body["groupBy"]
        ? (body["groupBy"] as Array<string>)
        : undefined;

      const aggregationField: string | undefined = body["aggregationField"]
        ? (body["aggregationField"] as string)
        : undefined;

      /*
       * A sum, an average, a minimum, a maximum or a percentile reads the
       * attribute it is of: there is no average of nothing.
       */
      if (isNumericLogAnalyticsAggregation(aggregation) && !aggregationField) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute. Set aggregationField to its key, such as duration_ms.",
          ),
        );
      }

      /*
       * Clamped to a whole number from 1 to 1,000, as the trace analytics
       * clamp theirs: `limit` flows into LIMIT, so a negative, fractional
       * or huge one failed the read in ClickHouse. A number written as text
       * is read as one.
       */
      const rawLimit: number = Number(body["limit"]);
      const limit: number | undefined =
        body["limit"] !== undefined &&
        body["limit"] !== null &&
        body["limit"] !== "" &&
        Number.isFinite(rawLimit)
          ? Math.min(Math.max(Math.trunc(rawLimit), 1), 1000)
          : undefined;

      const resourceScopes: Array<ResourceEntityScope> | undefined =
        await resolveResourceScopesFromBody(body, databaseProps.tenantId);

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Log,
          props: databaseProps,
          requested: serviceIds,
          excluded: readExcludedServiceIds(body),
        });

      const request: AnalyticsRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        bucketSizeInMinutes,
        timezone,
        chartType,
        groupBy,
        aggregation,
        aggregationField,
        ...serviceFilter,
        /*
         * A host's, a pod's or a container's own Logs tab charts only its
         * own logs, as its list and its volume histogram show them.
         */
        entityKeys: readStringListField(body, "entityKeys"),
        resourceScopes,
        severityTexts,
        excludedSeverityTexts: readStringListField(
          body,
          "excludedSeverityTexts",
        ),
        bodySearchText,
        traceIds,
        spanIds,
        sessionIds,
        attributes: parseAttributeFilterRecord(body["attributes"]),
        limit,
      };

      request.hashedAddresses = await hashedAddressesOf(
        HashedAddressSignal.Logs,
        databaseProps.tenantId,
        request,
      );

      /*
       * Kept for the window's snapped slot, as the log histogram is
       * (#12265): the Logs analytics view, Logs Insights and a dashboard's
       * log charts read this for every viewer, on every refresh. The key is
       * the request after read-access scoping and hashed addresses, so a
       * reader with a narrower scope gets a key of their own. A read that
       * runs out of time throws (INTERACTIVE_READ_TIME_LIMIT), so nothing
       * partial is kept.
       */
      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: `telemetry-logs-analytics-${chartType}`,
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        keyPayload: request,
        work: async (): Promise<JSONObject> => {
          if (chartType === "timeseries") {
            const data: Array<AnalyticsTimeseriesRow> =
              await LogAggregationService.getAnalyticsTimeseries(request);

            return {
              data: data as unknown as JSONObject,
              ...dayBarTimezoneField(bucketSizeInMinutes, timezone),
            };
          }

          if (chartType === "toplist") {
            const data: Array<AnalyticsTopItem> =
              await LogAggregationService.getAnalyticsTopList(request);

            return { data: data as unknown as JSONObject };
          }

          // table
          const data: Array<AnalyticsTableRow> =
            await LogAggregationService.getAnalyticsTable(request);

          return { data: data as unknown as JSONObject };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Log Error Pattern Endpoints ---

/*
 * Shared body parsing for the two error-pattern endpoints. Both take the
 * same filter shape as the histogram/facet endpoints so the Insights page
 * can hand its one scope (time range, service selection, severities) to
 * every panel it draws; the detail endpoint adds the pattern itself.
 *
 * Defensive about shapes throughout: these bodies come from the browser,
 * and a stringly-typed or null field must mean "no filter" rather than
 * becoming an active predicate that silently narrows the result.
 */
function parseErrorPatternFilterBody(
  body: JSONObject,
  projectId: ObjectID,
): Omit<ErrorPatternFilters, "startTime" | "endTime"> {
  const stringArray: (value: unknown) => Array<string> | undefined = (
    value: unknown,
  ): Array<string> | undefined => {
    if (!Array.isArray(value)) {
      return undefined;
    }

    const values: Array<string> = (value as Array<unknown>).filter(
      (item: unknown): item is string => {
        return typeof item === "string" && item.length > 0;
      },
    );

    return values.length > 0 ? values : undefined;
  };

  const serviceIdStrings: Array<string> | undefined = stringArray(
    body["serviceIds"],
  );

  return {
    projectId,
    serviceIds: serviceIdStrings
      ? serviceIdStrings.map((id: string): ObjectID => {
          return new ObjectID(id);
        })
      : undefined,
    entityKeys: stringArray(body["entityKeys"]),
    severityTexts: stringArray(body["severityTexts"]),
    bodySearchText:
      typeof body["bodySearchText"] === "string" &&
      body["bodySearchText"].trim().length > 0
        ? (body["bodySearchText"] as string)
        : undefined,
    traceIds: stringArray(body["traceIds"]),
    spanIds: stringArray(body["spanIds"]),
    sessionIds: stringArray(body["sessionIds"]),
    attributes: parseAttributeFilterRecord(body["attributes"]),
  };
}

/*
 * Default window for the error-pattern endpoints: 24 hours rather than the
 * one hour the histogram defaults to. "Top errors" is a question about a
 * period long enough for a pattern to establish itself; an hour of a quiet
 * service routinely has nothing in it.
 */
function parseErrorPatternWindow(body: JSONObject): {
  startTime: Date;
  endTime: Date;
} {
  const endTime: Date = body["endTime"]
    ? OneUptimeDate.fromString(body["endTime"] as string)
    : OneUptimeDate.getCurrentDate();

  const startTime: Date = body["startTime"]
    ? OneUptimeDate.fromString(body["startTime"] as string)
    : OneUptimeDate.addRemoveHours(endTime, -24);

  return { startTime, endTime };
}

router.post(
  "/telemetry/logs/error-patterns",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;
      const window: { startTime: Date; endTime: Date } =
        parseErrorPatternWindow(body);

      const request: TopErrorPatternsRequest = {
        ...(await scopeErrorPatternFilters(
          parseErrorPatternFilterBody(body, databaseProps.tenantId),
          databaseProps,
        )),
        ...window,
        resourceScopes: await resolveResourceScopesFromBody(
          body,
          databaseProps.tenantId,
        ),
        limit: typeof body["limit"] === "number" ? body["limit"] : undefined,
      };

      // Kept for the window's snapped minute, as the histograms are (#12267).
      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-logs-error-patterns",
        projectId: databaseProps.tenantId,
        startTime: window.startTime,
        endTime: window.endTime,
        keyPayload: request,
        work: async (): Promise<JSONObject> => {
          const patterns: Array<TopErrorPattern> =
            await LogAggregationService.getTopErrorPatterns(request);

          return {
            patterns: patterns as unknown as JSONObject,
          };
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * Everything the UI needs to explain ONE error pattern, in a single round
 * trip: when it fired, what else fired alongside it, what the occurrences
 * have in common, which resources and traces carry it, and a handful of
 * raw lines.
 *
 * Three reads, run at once (LogAggregationService.getErrorPatternDetail):
 * the pattern's occurrences, the patterns that fired alongside it, and its
 * newest lines. Each degrades its sections to empty on its own failure. A
 * correlation panel is supplementary information — one slow or unlucky
 * sub-query should cost the user that section, not the whole page.
 */
router.post(
  "/telemetry/logs/error-pattern-correlation",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const pattern: string =
        typeof body["pattern"] === "string" ? (body["pattern"] as string) : "";

      if (pattern.trim().length === 0) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("pattern is required"),
        );
      }

      const window: { startTime: Date; endTime: Date } =
        parseErrorPatternWindow(body);

      const bucketSizeInMinutes: number =
        typeof body["bucketSizeInMinutes"] === "number" &&
        body["bucketSizeInMinutes"] > 0
          ? (body["bucketSizeInMinutes"] as number)
          : computeDefaultBucketSize(window.startTime, window.endTime);

      const detailRequest: ErrorPatternTimelineRequest = {
        ...(await scopeErrorPatternFilters(
          parseErrorPatternFilterBody(body, databaseProps.tenantId),
          databaseProps,
        )),
        ...window,
        resourceScopes: await resolveResourceScopesFromBody(
          body,
          databaseProps.tenantId,
        ),
        pattern,
        bucketSizeInMinutes,
        limit: typeof body["limit"] === "number" ? body["limit"] : undefined,
      };

      /*
       * Kept for the window's snapped minute, as the histograms are
       * (#12267): a reader who opens the pattern again, or another reader
       * who opens it, is answered without a read. Not kept when a read
       * failed, so an empty section is not answered again.
       */
      const detailKept: { complete: boolean } = { complete: true };

      const responseBody: JSONObject = await runWithTelemetryWindowCache({
        namespace: "telemetry-logs-error-pattern-detail",
        projectId: databaseProps.tenantId,
        startTime: window.startTime,
        endTime: window.endTime,
        keyPayload: detailRequest,
        work: async (): Promise<JSONObject> => {
          const detail: ErrorPatternDetail =
            await LogAggregationService.getErrorPatternDetail(detailRequest);

          detailKept.complete = detail.failedReads.length === 0;

          return {
            pattern,
            bucketSizeInMinutes,
            timeline: detail.timeline as unknown as JSONObject,
            coOccurringPatterns:
              detail.coOccurringPatterns as unknown as JSONObject,
            attributes: detail.attributes as unknown as JSONObject,
            resources: detail.resources as unknown as JSONObject,
            traces: detail.traces as unknown as JSONObject,
            samples: detail.samples as unknown as JSONObject,
          };
        },
        shouldCache: (): boolean => {
          return detailKept.complete;
        },
      });

      return Response.sendJsonObjectResponse(req, res, responseBody);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Log Export Endpoint ---

router.post(
  "/telemetry/logs/export",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const limit: number = Math.min((body["limit"] as number) || 10000, 10000);

      const format: string = (body["format"] as string) || "json";

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const severityTexts: Array<string> | undefined = body["severityTexts"]
        ? (body["severityTexts"] as Array<string>)
        : undefined;

      const bodySearchText: string | undefined = body["bodySearchText"]
        ? (body["bodySearchText"] as string)
        : undefined;

      const traceIds: Array<string> | undefined = body["traceIds"]
        ? (body["traceIds"] as Array<string>)
        : undefined;

      const spanIds: Array<string> | undefined = body["spanIds"]
        ? (body["spanIds"] as Array<string>)
        : undefined;

      const sessionIds: Array<string> | undefined = body["sessionIds"]
        ? (body["sessionIds"] as Array<string>)
        : undefined;

      /*
       * The filters the histogram and the facets take, read the same way.
       * The export used to drop these three, so a file could hold every row
       * of the window while the search showed a handful.
       */
      const entityKeys: Array<string> | undefined = body["entityKeys"]
        ? (body["entityKeys"] as Array<string>)
        : undefined;

      const attributes: LogAttributeFilters | undefined = body["attributes"]
        ? (body["attributes"] as LogAttributeFilters)
        : undefined;

      const resourceScopes: Array<ResourceEntityScope> | undefined =
        await resolveResourceScopesFromBody(body, databaseProps.tenantId);

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Log,
          props: databaseProps,
          requested: serviceIds,
          excluded: readExcludedServiceIds(body),
        });

      const exportRequest: ExportLogsRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        limit,
        ...serviceFilter,
        entityKeys,
        resourceScopes,
        severityTexts,
        excludedSeverityTexts: readStringListField(
          body,
          "excludedSeverityTexts",
        ),
        bodySearchText,
        traceIds,
        spanIds,
        sessionIds,
        attributes,
        hashedAddresses: await hashedAddressesOf(
          HashedAddressSignal.Logs,
          databaseProps.tenantId,
          { bodySearchText, attributes },
        ),
      };

      const isCsv: boolean = format === "csv";
      const csvHeader: string =
        "time,primaryEntityId,severityText,severityNumber,body,traceId,spanId,attributes";

      const escapeCsv: (val: unknown) => string = (val: unknown): string => {
        const str: string =
          val === null || val === undefined ? "" : String(val);
        if (
          str.includes(",") ||
          str.includes('"') ||
          str.includes("\n") ||
          str.includes("\r")
        ) {
          return `"${str.replace(/"/g, '""')}"`;
        }
        return str;
      };

      const formatCsvRow: (row: JSONObject) => string = (
        row: JSONObject,
      ): string => {
        return [
          escapeCsv(row["time"]),
          escapeCsv(row["primaryEntityId"]),
          escapeCsv(row["severityText"]),
          escapeCsv(row["severityNumber"]),
          escapeCsv(row["body"]),
          escapeCsv(row["traceId"]),
          escapeCsv(row["spanId"]),
          escapeCsv(JSON.stringify(row["attributes"] || {})),
        ].join(",");
      };

      const formatJsonRow: (row: JSONObject) => string = (
        row: JSONObject,
      ): string => {
        return JSON.stringify(row, null, 2)
          .split("\n")
          .map((line: string): string => {
            return `  ${line}`;
          })
          .join("\n");
      };

      let headersWritten: boolean = false;
      let rowCount: number = 0;
      let clientDisconnected: boolean = false;
      const clientDisconnectedSentinel: Error = new Error(
        "Log export client disconnected",
      );

      if (typeof res.on === "function") {
        res.on("close", () => {
          if (!res.writableEnded) {
            clientDisconnected = true;
          }
        });
      }

      const writeResponseHeaders: () => void = (): void => {
        if (isCsv) {
          res.setHeader("Content-Type", "text/csv; charset=utf-8");
          res.setHeader(
            "Content-Disposition",
            "attachment; filename=logs-export.csv",
          );
        } else {
          res.setHeader("Content-Type", "application/json; charset=utf-8");
          res.setHeader(
            "Content-Disposition",
            "attachment; filename=logs-export.json",
          );
        }
        res.status(200);
      };

      /*
       * Stream rows directly from ClickHouse to the HTTP response one row at
       * a time so exporting up to 10,000 full log records never materializes
       * an entire multi-MB CSV/JSON string in Node heap. Headers are deferred
       * until the first row arrives (or the query completes with zero rows)
       * so pre-row errors like QueryTimeoutException (504) still flow to the
       * Express error handler cleanly.
       */
      try {
        await LogAggregationService.streamExportLogs(
          exportRequest,
          (row: JSONObject): void => {
            if (clientDisconnected || res.writableEnded) {
              throw clientDisconnectedSentinel;
            }

            if (!headersWritten) {
              headersWritten = true;
              writeResponseHeaders();
              res.write(isCsv ? csvHeader : "[\n");
            }

            if (isCsv) {
              res.write(`\n${formatCsvRow(row)}`);
            } else {
              res.write(
                rowCount === 0
                  ? formatJsonRow(row)
                  : `,\n${formatJsonRow(row)}`,
              );
            }

            rowCount++;
          },
        );
      } catch (streamErr: unknown) {
        if (streamErr === clientDisconnectedSentinel) {
          return;
        }
        if (!headersWritten && !res.headersSent) {
          throw streamErr;
        }
        logger.error("Error while streaming log export response");
        logger.error(streamErr);
        if (!res.writableEnded) {
          if (typeof res.destroy === "function") {
            res.destroy(
              streamErr instanceof Error
                ? streamErr
                : new Error(String(streamErr)),
            );
          } else {
            res.end();
          }
        }
        return;
      }

      if (clientDisconnected || res.writableEnded) {
        return;
      }

      if (!headersWritten) {
        writeResponseHeaders();
        res.write(isCsv ? csvHeader : "[]");
        res.end();
        return;
      }

      if (!isCsv) {
        res.write("\n]");
      }
      res.end();
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Log Context Endpoint ---

router.post(
  "/telemetry/logs/context",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const logId: string | undefined = body["logId"] as string | undefined;
      // `serviceId` is the pre-rename alias kept for stale clients.
      const primaryEntityId: string | undefined = (body["primaryEntityId"] ||
        body["serviceId"]) as string | undefined;
      const time: string | undefined = body["time"] as string | undefined;

      if (!logId || !primaryEntityId || !time) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("logId, primaryEntityId, and time are required"),
        );
      }

      const count: number = (body["count"] as number) || 5;

      const sessionIds: Array<string> | undefined = body["sessionIds"]
        ? (body["sessionIds"] as Array<string>)
        : undefined;

      /*
       * The surrounding lines of a resource whose logs the caller may not
       * read are what a resource with no logs has: none.
       */
      if (
        !TelemetryReadScopeUtil.isReadable(
          await TelemetryReadAccess.getScope(Log, databaseProps),
          primaryEntityId,
        )
      ) {
        return Response.sendJsonObjectResponse(req, res, {
          before: [],
          after: [],
        });
      }

      const result: {
        before: Array<JSONObject>;
        after: Array<JSONObject>;
      } = await LogAggregationService.getLogContext({
        projectId: databaseProps.tenantId,
        primaryEntityId: new ObjectID(primaryEntityId),
        time: OneUptimeDate.fromString(time),
        logId,
        count,
        sessionIds,
      });

      return Response.sendJsonObjectResponse(req, res, {
        before: result.before as unknown as JSONObject,
        after: result.after as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Drop Filter Estimate Endpoint ---

router.post(
  "/telemetry/logs/drop-filter-estimate",
  ...requireLogReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const filterQuery: string | undefined = body["filterQuery"] as
        | string
        | undefined;

      if (!filterQuery) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("filterQuery is required"),
        );
      }

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -24);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const severityTexts: Array<string> | undefined = body["severityTexts"]
        ? (body["severityTexts"] as Array<string>)
        : undefined;

      const result: {
        totalLogs: number;
        matchingLogs: number;
        estimatedReductionPercent: number;
      } = await LogAggregationService.getDropFilterEstimate({
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        filterQuery,
        ...(await TelemetryReadAccess.getServiceFilter({
          modelType: Log,
          props: databaseProps,
          requested: serviceIds,
        })),
        severityTexts,
      });

      return Response.sendJsonObjectResponse(req, res, {
        totalLogs: result.totalLogs,
        matchingLogs: result.matchingLogs,
        estimatedReductionPercent: result.estimatedReductionPercent,
      } as unknown as JSONObject);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Helpers ---

/*
 * The trace filters narrowed to the spans the caller may read: the
 * services they asked for that they may read (or every one they may, when
 * they asked for none), and never a blocked one.
 */
function scopeTraceFilters(
  filters: TraceFilters,
  scope: TelemetryReadScope,
): TraceFilters {
  return {
    ...filters,
    // The services the reader left out, joined to the ones a block takes away.
    ...TelemetryReadScopeUtil.toServiceFilter(
      scope,
      filters.serviceIds,
      filters.excludedServiceIds,
    ),
  };
}

/*
 * The error-pattern filters narrowed to the logs the caller may read, the
 * same way for the top list and every drill-down so they agree.
 */
async function scopeErrorPatternFilters(
  filters: Omit<ErrorPatternFilters, "startTime" | "endTime">,
  databaseProps: DatabaseCommonInteractionProps,
): Promise<Omit<ErrorPatternFilters, "startTime" | "endTime">> {
  return {
    ...filters,
    ...(await TelemetryReadAccess.getServiceFilter({
      modelType: Log,
      props: databaseProps,
      requested: filters.serviceIds,
    })),
    hashedAddresses: await hashedAddressesOf(
      HashedAddressSignal.Logs,
      filters.projectId,
      filters,
    ),
  };
}

/*
 * The project's IP Address Hash tokens for a chart's, a facet's, an
 * export's or an insight's request, when its search names an address and
 * the project hashes addresses out of the signal: its free text and
 * attribute filters then match an address's token too, as the list's do
 * (HashedAddressSearch, #10418). None otherwise, and the request reads as
 * it did.
 */
async function hashedAddressesOf(
  signal: HashedAddressSignal,
  projectId: ObjectID,
  request: Parameters<typeof HashedAddressSearch.getRequestTexts>[0],
): Promise<HashedAddressTokens | undefined> {
  return await HashedAddressSearch.getTokensForRequest({
    projectId,
    signal,
    request,
  });
}

/*
 * The profile reads' service filter, in the shape their requests take:
 * no key at all for a value that is not set.
 */
async function getProfileServiceFilter(
  modelType: typeof Profile | typeof ProfileSample,
  databaseProps: DatabaseCommonInteractionProps,
  requested: Array<ObjectID> | undefined,
): Promise<{
  serviceIds?: Array<ObjectID>;
  excludedServiceIds?: Array<ObjectID>;
}> {
  const filter: TelemetryServiceFilter =
    await TelemetryReadAccess.getServiceFilter({
      modelType: modelType,
      props: databaseProps,
      requested: requested,
    });

  return {
    ...(filter.serviceIds !== undefined && { serviceIds: filter.serviceIds }),
    ...(filter.excludedServiceIds !== undefined && {
      excludedServiceIds: filter.excludedServiceIds,
    }),
  };
}

/*
 * The reader's zone a histogram or an analytics chart names (`timezone`),
 * read as an aggregate's is: undefined for none, a 400 for a zone the
 * Timezone list does not hold. A bar of a day then starts at its midnight
 * (TelemetryHistogramBuckets, #7923).
 */
function readHistogramTimezone(body: JSONObject): Timezone | undefined {
  return TelemetryHistogramBuckets.readTimezone(body["timezone"]);
}

/*
 * What an answer says of its bars besides the buckets: the zone its day
 * bars were cut in, when they were cut in one, so the chart finds where a
 * day ends - a day the clocks change on is 23 or 25 hours - and labels each
 * bar by its date. Nothing for any other bar.
 */
function dayBarTimezoneField(
  bucketSizeInMinutes: number,
  timezone: Timezone | undefined,
): JSONObject {
  const zone: Timezone | null = TelemetryHistogramBuckets.getDayBarTimezone({
    bucketSizeInMinutes: bucketSizeInMinutes,
    timezone: timezone,
  });

  return zone ? { bucketTimezone: zone } : {};
}

function computeDefaultBucketSize(startTime: Date, endTime: Date): number {
  const diffMs: number = endTime.getTime() - startTime.getTime();
  const diffMinutes: number = diffMs / (1000 * 60);

  if (diffMinutes <= 60) {
    return 1;
  }

  if (diffMinutes <= 360) {
    return 5;
  }

  if (diffMinutes <= 1440) {
    return 15;
  }

  if (diffMinutes <= 10080) {
    return 60;
  }

  if (diffMinutes <= 43200) {
    return 360;
  }

  return 1440;
}

// --- Profile Get Attributes Endpoint ---

router.post(
  "/telemetry/profiles/get-attributes",
  ...requireProfileReadAccess,
  async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
    return getAttributes(req, res, next, TelemetryType.Profile);
  },
);

// --- Profile Flamegraph Endpoint ---

router.post(
  "/telemetry/profiles/flamegraph",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const profileId: string | undefined = body["profileId"]
        ? (body["profileId"] as string)
        : undefined;

      const startTime: Date | undefined = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : undefined;

      const endTime: Date | undefined = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : undefined;

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const traceId: string | undefined =
        body["traceId"] && typeof body["traceId"] === "string"
          ? (body["traceId"] as string)
          : undefined;

      const spanIds: Array<string> | undefined = Array.isArray(body["spanIds"])
        ? (body["spanIds"] as Array<string>).filter(
            (s: unknown): s is string => {
              return typeof s === "string" && s.length > 0;
            },
          )
        : undefined;

      /*
       * A traceId bounds the read as tightly as a profileId (bloom-indexed
       * point lookup), so it also satisfies the scoping requirement.
       */
      if (!profileId && !startTime && !traceId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Either profileId, startTime, or traceId must be provided",
          ),
        );
      }

      const request: FlamegraphRequest = {
        projectId: databaseProps.tenantId,
        ...(profileId !== undefined && { profileId }),
        ...(startTime !== undefined && { startTime }),
        ...(endTime !== undefined && { endTime }),
        ...(await getProfileServiceFilter(
          ProfileSample,
          databaseProps,
          serviceIds,
        )),
        ...(profileType !== undefined && { profileType }),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
        ...(traceId !== undefined && { traceId }),
        ...(spanIds !== undefined && spanIds.length > 0 && { spanIds }),
      };

      const result: FlamegraphResult =
        await ProfileAggregationService.getFlamegraph(request);

      return Response.sendJsonObjectResponse(req, res, {
        flamegraph: result.flamegraph as unknown as JSONObject,
        truncated: result.truncated,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Function List Endpoint ---

router.post(
  "/telemetry/profiles/function-list",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const profileId: string | undefined = body["profileId"]
        ? (body["profileId"] as string)
        : undefined;

      const traceId: string | undefined =
        body["traceId"] && typeof body["traceId"] === "string"
          ? (body["traceId"] as string)
          : undefined;

      const spanIds: Array<string> | undefined = Array.isArray(body["spanIds"])
        ? (body["spanIds"] as Array<string>).filter(
            (s: unknown): s is string => {
              return typeof s === "string" && s.length > 0;
            },
          )
        : undefined;

      /*
       * Only default the window when neither profileId nor traceId is
       * given: a profile's samples are bounded by the profile itself (and
       * a trace's by the trace), so a defaulted last-hour window would
       * silently exclude anything captured before the window started.
       */
      const startTime: Date | undefined = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : profileId || traceId
          ? undefined
          : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date | undefined = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : profileId || traceId
          ? undefined
          : OneUptimeDate.getCurrentDate();

      if (!profileId && !startTime && !traceId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Either profileId, startTime, or traceId must be provided",
          ),
        );
      }

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const limit: number | undefined = body["limit"]
        ? (body["limit"] as number)
        : undefined;

      const sortBy:
        | "selfValue"
        | "totalValue"
        | "sampleCount"
        | "ownValue"
        | undefined = body["sortBy"]
        ? (body["sortBy"] as
            | "selfValue"
            | "totalValue"
            | "sampleCount"
            | "ownValue")
        : undefined;

      const request: FunctionListRequest = {
        projectId: databaseProps.tenantId,
        ...(startTime !== undefined && { startTime }),
        ...(endTime !== undefined && { endTime }),
        ...(profileId !== undefined && { profileId }),
        ...(await getProfileServiceFilter(
          ProfileSample,
          databaseProps,
          serviceIds,
        )),
        ...(profileType !== undefined && { profileType }),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
        ...(traceId !== undefined && { traceId }),
        ...(spanIds !== undefined && spanIds.length > 0 && { spanIds }),
        ...(limit !== undefined && { limit }),
        ...(sortBy !== undefined && { sortBy }),
      };

      const result: FunctionListResult =
        await ProfileAggregationService.getFunctionList(request);

      return Response.sendJsonObjectResponse(req, res, {
        functions: result.functions as unknown as JSONObject,
        windowTotal: result.windowTotal,
        windowSampleCount: result.windowSampleCount,
        truncated: result.truncated,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Service Hot Spots Endpoint ---

/*
 * For each service asked for, what /telemetry/profiles/function-list
 * answers for that service alone, sorted by self time with a limit of one:
 * the Profiles overview reads each service's hot spot from it, every
 * service in one read (#12259). Only the services the caller may read are
 * answered, each under the id it was asked for.
 */
router.post(
  "/telemetry/profiles/service-hot-spots",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("A project scope is required."),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      // Each service once, under the id it was first asked for.
      const askedFor: Map<string, string> = new Map();

      for (const id of Array.isArray(body["serviceIds"])
        ? (body["serviceIds"] as Array<unknown>)
        : []) {
        if (typeof id !== "string" || id.trim().length === 0) {
          continue;
        }

        const normalized: string = TelemetryReadScopeUtil.normalizeId(id);

        if (!askedFor.has(normalized)) {
          askedFor.set(normalized, id);
        }
      }

      if (askedFor.size === 0) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Name at least one service in serviceIds to read its hot spot.",
          ),
        );
      }

      if (askedFor.size > PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `Ask for at most ${PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES} services' hot spots at once.`,
          ),
        );
      }

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const scope: {
        serviceIds?: Array<ObjectID>;
        excludedServiceIds?: Array<ObjectID>;
      } = await getProfileServiceFilter(
        ProfileSample,
        databaseProps,
        Array.from(askedFor.values()).map((id: string): ObjectID => {
          return new ObjectID(id);
        }),
      );

      const answers: Array<ServiceHotSpotsItem> =
        await ProfileAggregationService.getServiceHotSpots({
          projectId: databaseProps.tenantId,
          startTime,
          endTime,
          serviceIds: scope.serviceIds || [],
          ...(scope.excludedServiceIds !== undefined && {
            excludedServiceIds: scope.excludedServiceIds,
          }),
          ...(profileType !== undefined && { profileType }),
          ...(profileTypes !== undefined &&
            profileTypes.length > 0 && { profileTypes }),
        });

      const services: Array<ServiceHotSpotsItem> = [];

      for (const answer of answers) {
        const askedAs: string | undefined = askedFor.get(
          TelemetryReadScopeUtil.normalizeId(answer.serviceId),
        );

        if (askedAs !== undefined) {
          services.push({ ...answer, serviceId: askedAs });
        }
      }

      return Response.sendJsonObjectResponse(req, res, {
        services: services as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Service Activity Endpoint ---

router.post(
  "/telemetry/profiles/service-activity",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const request: ServiceActivityRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        ...(await getProfileServiceFilter(Profile, databaseProps, undefined)),
        ...(profileType !== undefined && { profileType }),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
      };

      const activity: Array<ServiceActivityItem> =
        await ProfileAggregationService.getServiceActivity(request);

      return Response.sendJsonObjectResponse(req, res, {
        activity: activity as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile pprof Export Endpoint ---

router.get(
  "/telemetry/profiles/:profileId/pprof",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const profileId: string | undefined = req.params["profileId"];

      if (!profileId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("profileId is required"),
        );
      }

      /*
       * Both reads run as root, so they are narrowed to the profiles of
       * resources the caller may read here; any other profile is "not
       * found", like one that does not exist.
       */
      const [profileScope, sampleScope]: [
        TelemetryReadScope,
        TelemetryReadScope,
      ] = await Promise.all([
        TelemetryReadAccess.getScope(Profile, databaseProps),
        TelemetryReadAccess.getScope(ProfileSample, databaseProps),
      ]);

      // Fetch profile metadata
      const profiles: Array<Profile> = await ProfileService.findBy({
        query: TelemetryReadScopeUtil.applyToQuery(
          {
            projectId: databaseProps.tenantId,
            profileId: profileId,
          },
          "primaryEntityId",
          profileScope,
        ),
        select: {
          profileId: true,
          profileType: true,
          unit: true,
          periodType: true,
          period: true,
          startTime: true,
          endTime: true,
          durationNano: true,
        },
        limit: 1,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      if (!profiles[0]) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Profile not found"),
        );
      }

      const profile: Profile = profiles[0];

      /*
       * The samples are read over when the profile ran (#12260): read by
       * its id alone, the read opened every day of the retention. The
       * caller may read the profile, so its time is looked up by its id
       * alone: every row of it, the widest time. A profile whose time is
       * not found is read as before.
       */
      const sampleTime: ProfileSampleTime | null =
        await ProfileAggregationService.getProfileSampleTime({
          projectId: databaseProps.tenantId,
          profileId: profileId,
        });

      // Fetch profile samples
      const samplesResult: Array<ProfileSample> =
        await ProfileSampleService.findBy({
          query: TelemetryReadScopeUtil.applyToQuery(
            {
              projectId: databaseProps.tenantId,
              profileId: profileId,
              ...(sampleTime && {
                time: new InBetween<Date>(
                  sampleTime.startTime,
                  sampleTime.endTime,
                ),
              }),
            },
            "primaryEntityId",
            sampleScope,
          ),
          select: {
            stacktrace: true,
            value: true,
            labels: true,
          },
          limit: 50000,
          skip: 0,
          sort: {
            value: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
        });

      const pprofSamples: Array<PprofSample> = samplesResult.map(
        (sample: ProfileSample): PprofSample => {
          return {
            stacktrace: sample.stacktrace || [],
            value: sample.value || 0,
            labels: sample.labels as JSONObject | undefined,
          };
        },
      );

      const pprofProfile: PprofProfile = {
        profileId: profile.profileId || profileId,
        profileType: profile.profileType || "cpu",
        unit: profile.unit || "nanoseconds",
        periodType: profile.periodType || "cpu",
        period: profile.period || 0,
        startTimeNanos: profile.startTime
          ? new Date(profile.startTime).getTime() * 1000000
          : 0,
        endTimeNanos: profile.endTime
          ? new Date(profile.endTime).getTime() * 1000000
          : 0,
        durationNanos: profile.durationNano || 0,
        samples: pprofSamples,
      };

      const compressed: Buffer =
        await PprofEncoder.encodeAndCompress(pprofProfile);

      res.setHeader("Content-Type", "application/x-protobuf");
      res.setHeader(
        "Content-Disposition",
        `attachment; filename=profile-${profileId}.pb.gz`,
      );
      res.setHeader("Content-Length", compressed.length.toString());
      res.send(compressed);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Diff Flamegraph Endpoint ---

router.post(
  "/telemetry/profiles/diff-flamegraph",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const baselineStartTime: Date | undefined = body["baselineStartTime"]
        ? OneUptimeDate.fromString(body["baselineStartTime"] as string)
        : undefined;

      const baselineEndTime: Date | undefined = body["baselineEndTime"]
        ? OneUptimeDate.fromString(body["baselineEndTime"] as string)
        : undefined;

      const comparisonStartTime: Date | undefined = body["comparisonStartTime"]
        ? OneUptimeDate.fromString(body["comparisonStartTime"] as string)
        : undefined;

      const comparisonEndTime: Date | undefined = body["comparisonEndTime"]
        ? OneUptimeDate.fromString(body["comparisonEndTime"] as string)
        : undefined;

      if (
        !baselineStartTime ||
        !baselineEndTime ||
        !comparisonStartTime ||
        !comparisonEndTime
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "baselineStartTime, baselineEndTime, comparisonStartTime, and comparisonEndTime are all required",
          ),
        );
      }

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const request: DiffFlamegraphRequest = {
        projectId: databaseProps.tenantId,
        baselineStartTime,
        baselineEndTime,
        comparisonStartTime,
        comparisonEndTime,
        ...(await getProfileServiceFilter(
          ProfileSample,
          databaseProps,
          serviceIds,
        )),
        ...(profileType !== undefined && { profileType }),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
      };

      const result: { diffFlamegraph: DiffFlamegraphNode; truncated: boolean } =
        await ProfileAggregationService.getDiffFlamegraph(request);

      /*
       * `truncated` is surfaced so the UI can warn that the diff was built
       * from a capped sample set rather than the full window.
       */
      return Response.sendJsonObjectResponse(req, res, {
        diffFlamegraph: result.diffFlamegraph as unknown as JSONObject,
        truncated: result.truncated,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Function Focus Endpoint ---

router.post(
  "/telemetry/profiles/function-focus",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const functionName: string | undefined =
        body["functionName"] && typeof body["functionName"] === "string"
          ? (body["functionName"] as string)
          : undefined;

      if (!functionName) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("functionName is required"),
        );
      }

      /*
       * fileName participates in frame identity (frames match on
       * functionName + fileName; line numbers are ignored so identity
       * survives deploys) but may legitimately be empty: folded uploads
       * produce bare frames with no file information.
       */
      const fileName: string =
        typeof body["fileName"] === "string"
          ? (body["fileName"] as string)
          : "";

      const profileId: string | undefined = body["profileId"]
        ? (body["profileId"] as string)
        : undefined;

      const startTime: Date | undefined = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : undefined;

      const endTime: Date | undefined = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : undefined;

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const traceId: string | undefined =
        body["traceId"] && typeof body["traceId"] === "string"
          ? (body["traceId"] as string)
          : undefined;

      const spanIds: Array<string> | undefined = Array.isArray(body["spanIds"])
        ? (body["spanIds"] as Array<string>).filter(
            (s: unknown): s is string => {
              return typeof s === "string" && s.length > 0;
            },
          )
        : undefined;

      /*
       * A traceId bounds the read as tightly as a profileId (bloom-indexed
       * point lookup), so it also satisfies the scoping requirement.
       */
      if (!profileId && !startTime && !traceId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Either profileId, startTime, or traceId must be provided",
          ),
        );
      }

      const request: FunctionFocusRequest = {
        projectId: databaseProps.tenantId,
        functionName,
        fileName,
        ...(profileId !== undefined && { profileId }),
        ...(startTime !== undefined && { startTime }),
        ...(endTime !== undefined && { endTime }),
        ...(await getProfileServiceFilter(
          ProfileSample,
          databaseProps,
          serviceIds,
        )),
        ...(profileType !== undefined && { profileType }),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
        ...(traceId !== undefined && { traceId }),
        ...(spanIds !== undefined && spanIds.length > 0 && { spanIds }),
      };

      const result: FunctionFocusResult =
        await ProfileAggregationService.getFunctionFocus(request);

      return Response.sendJsonObjectResponse(req, res, {
        functionName: result.functionName,
        fileName: result.fileName,
        lineNumber: result.lineNumber,
        totalValue: result.totalValue,
        selfValue: result.selfValue,
        sampleCount: result.sampleCount,
        windowTotal: result.windowTotal,
        windowSampleCount: result.windowSampleCount,
        callers: result.callers as unknown as JSONObject,
        callees: result.callees as unknown as JSONObject,
        truncated: result.truncated,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Breakdown Endpoint ---

router.post(
  "/telemetry/profiles/breakdown",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const startTime: Date | undefined = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : undefined;

      const endTime: Date | undefined = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : undefined;

      /*
       * breakdownBy is either the reserved key 'service' (grouping by
       * primaryEntityId, resolved to display names by the UI) or a Profile
       * attribute key.
       */
      const breakdownBy: string | undefined =
        body["breakdownBy"] && typeof body["breakdownBy"] === "string"
          ? (body["breakdownBy"] as string)
          : undefined;

      if (!startTime || !endTime || !breakdownBy) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "startTime, endTime, and breakdownBy are all required",
          ),
        );
      }

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileType: string | undefined = body["profileType"]
        ? (body["profileType"] as string)
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const limit: number | undefined = body["limit"]
        ? (body["limit"] as number)
        : undefined;

      const request: BreakdownRequest = {
        projectId: databaseProps.tenantId,
        startTime,
        endTime,
        breakdownBy,
        ...(await getProfileServiceFilter(Profile, databaseProps, serviceIds)),
        ...(profileType !== undefined && { profileType }),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
        ...(limit !== undefined && { limit }),
      };

      const result: BreakdownResult =
        await ProfileAggregationService.getBreakdown(request);

      return Response.sendJsonObjectResponse(req, res, {
        items: result.items as unknown as JSONObject,
        totalSampleCount: result.totalSampleCount,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Function Comparison Endpoint ---

/*
 * The same scope in two windows - before and after a deploy, or this period
 * and the one before - with every function's share of its own window's time
 * on each side, the biggest change first. Answers "what got slower?" on the
 * Profiler's compare view; the AI tools ask the same read.
 */
router.post(
  "/telemetry/profiles/function-comparison",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const readDate: (key: string) => Date | undefined = (
        key: string,
      ): Date | undefined => {
        return body[key]
          ? OneUptimeDate.fromString(body[key] as string)
          : undefined;
      };

      const beforeStartTime: Date | undefined = readDate("beforeStartTime");
      const beforeEndTime: Date | undefined = readDate("beforeEndTime");
      const afterStartTime: Date | undefined = readDate("afterStartTime");
      const afterEndTime: Date | undefined = readDate("afterEndTime");

      if (
        !beforeStartTime ||
        !beforeEndTime ||
        !afterStartTime ||
        !afterEndTime
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "beforeStartTime, beforeEndTime, afterStartTime and afterEndTime are all required",
          ),
        );
      }

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileTypes: Array<string> | undefined = Array.isArray(
        body["profileTypes"],
      )
        ? (body["profileTypes"] as Array<string>).filter(
            (t: unknown): t is string => {
              return typeof t === "string" && t.length > 0;
            },
          )
        : undefined;

      const limit: number | undefined =
        typeof body["limit"] === "number"
          ? (body["limit"] as number)
          : undefined;

      const request: FunctionComparisonRequest = {
        projectId: databaseProps.tenantId,
        beforeStartTime,
        beforeEndTime,
        afterStartTime,
        afterEndTime,
        ...(await getProfileServiceFilter(
          ProfileSample,
          databaseProps,
          serviceIds,
        )),
        ...(profileTypes !== undefined &&
          profileTypes.length > 0 && { profileTypes }),
        ...(limit !== undefined && { limit }),
      };

      const result: FunctionComparisonResult =
        await ProfileAggregationService.getFunctionComparison(request);

      return Response.sendJsonObjectResponse(req, res, {
        changes: result.changes as unknown as JSONObject,
        before: result.before as unknown as JSONObject,
        after: result.after as unknown as JSONObject,
        isFooted: result.isFooted,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Types Endpoint ---

/*
 * The raw profile types a scope has data for in a window, with their unit
 * and volume, so the Profiler offers only what there is to analyze (CPU
 * time, memory, ...) and reads each kind in one unit.
 */
router.post(
  "/telemetry/profiles/profile-types",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const startTime: Date = body["startTime"]
        ? OneUptimeDate.fromString(body["startTime"] as string)
        : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);

      const endTime: Date = body["endTime"]
        ? OneUptimeDate.fromString(body["endTime"] as string)
        : OneUptimeDate.getCurrentDate();

      const serviceIds: Array<ObjectID> | undefined = body["serviceIds"]
        ? (body["serviceIds"] as Array<string>).map((id: string) => {
            return new ObjectID(id);
          })
        : undefined;

      const profileTypes: Array<ProfileTypeActivity> =
        await ProfileAggregationService.getProfileTypeActivity({
          projectId: databaseProps.tenantId,
          startTime,
          endTime,
          ...(await getProfileServiceFilter(
            Profile,
            databaseProps,
            serviceIds,
          )),
        });

      return Response.sendJsonObjectResponse(req, res, {
        profileTypes: profileTypes as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Monitor Preview Endpoint ---

/*
 * What a Profiles monitor with these settings would read right now: the
 * profiles its window counts and, when it names a function, that
 * function's share of the window - read with the same query the monitor's
 * check runs (ProfileMonitorShare), narrowed to the services the caller
 * may read. The monitor form shows it under the settings, so a threshold
 * is picked from what the function takes today.
 */
router.post(
  "/telemetry/profiles/monitor-preview",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = (req.body as JSONObject) || {};
      const step: MonitorStepProfileMonitor = {
        ...MonitorStepProfileMonitorUtil.fromJSON(body),
        // A preview reads at most the longest window the form offers.
        lastXSecondsOfProfiles: Math.min(
          Math.max(Number(body["lastXSecondsOfProfiles"]) || 300, 60),
          24 * 60 * 60,
        ),
      };

      const scope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        Profile,
        databaseProps,
      );

      const query: Query<Profile> = TelemetryReadScopeUtil.applyToQuery(
        MonitorStepProfileMonitorUtil.toQuery(step),
        "primaryEntityId",
        scope,
      );
      query.projectId = databaseProps.tenantId;

      const [profileCount, functionShare]: [
        PositiveNumber,
        ProfileFunctionShareReading | null,
      ] = await Promise.all([
        ProfileService.countBy({
          query,
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: { isRoot: true },
        }),
        ProfileMonitorShare.measure({
          projectId: databaseProps.tenantId,
          monitorStepProfileMonitor: step,
          scope,
        }),
      ]);

      const window: InBetween<Date> = query.startTime as InBetween<Date>;

      return Response.sendJsonObjectResponse(req, res, {
        profileCount: profileCount.toNumber(),
        functionShare: functionShare as unknown as JSONObject,
        startTime: new Date(window.startValue).toISOString(),
        endTime: new Date(window.endValue).toISOString(),
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Telemetry Monitor Rule Preview Endpoints ---

/*
 * What a Logs, Traces or Exceptions monitor's rule would have compared over
 * the hours before now: the monitor's count for each window of its length
 * (TelemetryRulePreviewService), read with the monitor's own query and
 * narrowed to the services the caller may read. The monitor form draws it
 * beside the rule's threshold, so a person sees what is normal and when
 * the rule would have fired before they save it. The body is the monitor
 * step's settings for that signal, as the form holds them.
 */
type RulePreviewHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  databaseProps: DatabaseCommonInteractionProps & { tenantId: ObjectID },
  body: JSONObject,
) => Promise<void>;

const handleRulePreview: (
  handler: RulePreviewHandler,
) => (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = (handler: RulePreviewHandler) => {
  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: unknown = req.body;

      if (!body || typeof body !== "object" || Array.isArray(body)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("The monitor's settings are required"),
        );
      }

      await handler(
        req,
        res,
        databaseProps as DatabaseCommonInteractionProps & {
          tenantId: ObjectID;
        },
        body as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  };
};

// A window the forms offer, in seconds: anything else is refused.
const readRulePreviewWindow: (value: unknown) => number = (
  value: unknown,
): number => {
  const seconds: number = typeof value === "number" ? value : Number(value);

  if (!Number.isFinite(seconds) || seconds <= 0) {
    throw new BadDataException(
      "The monitor's window must be a number of seconds",
    );
  }

  return TelemetryRulePreviewUtil.clampWindow(seconds);
};

router.post(
  "/telemetry/logs/monitor-preview",
  ...requireLogReadAccess,
  handleRulePreview(
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      databaseProps: DatabaseCommonInteractionProps & { tenantId: ObjectID },
      body: JSONObject,
    ): Promise<void> => {
      const logMonitor: MonitorStepLogMonitor = {
        ...MonitorStepLogMonitorUtil.fromJSON(body),
        body: typeof body["body"] === "string" ? (body["body"] as string) : "",
        severityTexts: Array.isArray(body["severityTexts"])
          ? (body["severityTexts"] as Array<unknown>).filter(
              (value: unknown): value is LogSeverity => {
                return Object.values(LogSeverity).includes(
                  value as LogSeverity,
                );
              },
            )
          : [],
        lastXSecondsOfLogs: readRulePreviewWindow(body["lastXSecondsOfLogs"]),
      };

      const answer: TelemetryRulePreviewAnswer =
        await TelemetryRulePreviewService.previewLogs({
          projectId: databaseProps.tenantId,
          logMonitor,
          scope: await TelemetryReadAccess.getScope(Log, databaseProps),
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        answer as unknown as JSONObject,
      );
    },
  ),
);

router.post(
  "/telemetry/traces/monitor-preview",
  ...requireTraceReadAccess,
  handleRulePreview(
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      databaseProps: DatabaseCommonInteractionProps & { tenantId: ObjectID },
      body: JSONObject,
    ): Promise<void> => {
      const traceMonitor: MonitorStepTraceMonitor = {
        ...MonitorStepTraceMonitorUtil.fromJSON(body),
        spanName:
          typeof body["spanName"] === "string"
            ? (body["spanName"] as string)
            : "",
        spanStatuses: Array.isArray(body["spanStatuses"])
          ? (body["spanStatuses"] as Array<unknown>).filter(
              (value: unknown): value is SpanStatus => {
                return Object.values(SpanStatus).includes(value as SpanStatus);
              },
            )
          : [],
        lastXSecondsOfSpans: readRulePreviewWindow(body["lastXSecondsOfSpans"]),
      };

      const answer: TelemetryRulePreviewAnswer =
        await TelemetryRulePreviewService.previewSpans({
          projectId: databaseProps.tenantId,
          traceMonitor,
          scope: await TelemetryReadAccess.getScope(Span, databaseProps),
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        answer as unknown as JSONObject,
      );
    },
  ),
);

router.post(
  "/telemetry/exceptions/monitor-preview",
  ...requireExceptionReadAccess,
  handleRulePreview(
    async (
      req: ExpressRequest,
      res: ExpressResponse,
      databaseProps: DatabaseCommonInteractionProps & { tenantId: ObjectID },
      body: JSONObject,
    ): Promise<void> => {
      const exceptionMonitor: MonitorStepExceptionMonitor = {
        ...MonitorStepExceptionMonitorUtil.fromJSON(body),
        lastXSecondsOfExceptions: readRulePreviewWindow(
          body["lastXSecondsOfExceptions"],
        ),
      };

      const answer: TelemetryRulePreviewAnswer =
        await TelemetryRulePreviewService.previewExceptions({
          projectId: databaseProps.tenantId,
          exceptionMonitor,
          scope: await TelemetryReadAccess.getScope(
            ExceptionInstance,
            databaseProps,
          ),
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        answer as unknown as JSONObject,
      );
    },
  ),
);

/*
 * THE EXCEPTIONS AN EXCEPTIONS MONITOR'S FILTERS MATCH, a page at a time:
 * the list under its form's "Matching exceptions" (#12661). The form's
 * table reads it as it reads any list of exceptions - the query, select
 * and sort in the body, limit and skip as parameters (AnalyticsModelAPI
 * .getList) - with the monitor's settings beside them (exceptionMonitor).
 * The exceptions the monitor does not count are left out here, as its
 * check leaves them out (TelemetryRulePreviewService.listExceptions): the
 * form used to send their fingerprints in the query, up to 5,000, and
 * ClickHouse refuses a parameter over 128 KiB, so past about 1,800 the
 * list failed to load. Answered as the list of exceptions answers (one
 * row past the page read, to say whether there is another).
 */
router.post(
  "/telemetry/exceptions/monitor-preview/list",
  ...requireExceptionReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "This request names no project. Send the project's ID in the tenantid header.",
          ),
        );
      }

      const skip: number = req.query["skip"]
        ? new PositiveNumber(req.query["skip"] as string).toNumber()
        : 0;
      const limit: number = req.query["limit"]
        ? new PositiveNumber(req.query["limit"] as string).toNumber()
        : DEFAULT_LIMIT;

      if (limit > LIMIT_PER_PROJECT) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `A page holds at most ${LIMIT_PER_PROJECT} exceptions.`,
          ),
        );
      }

      const body: JSONObject = (req.body || {}) as JSONObject;
      const readObject: (value: unknown) => JSONObject = (
        value: unknown,
      ): JSONObject => {
        return value && typeof value === "object" && !Array.isArray(value)
          ? (JSONFunctions.deserialize(value as JSONObject) as JSONObject)
          : {};
      };
      const settings: unknown = body["exceptionMonitor"];

      const list: Array<ExceptionInstance> =
        await TelemetryRulePreviewService.listExceptions({
          projectId: databaseProps.tenantId,
          exceptionMonitor: MonitorStepExceptionMonitorUtil.fromJSON(
            settings && typeof settings === "object" && !Array.isArray(settings)
              ? (settings as JSONObject)
              : {},
          ),
          query: readObject(body["query"]) as Query<ExceptionInstance>,
          select: readObject(
            body["select"],
          ) as AnalyticsSelect<ExceptionInstance>,
          sort: readObject(body["sort"]) as AnalyticsSort<ExceptionInstance>,
          skip,
          limit: limit + 1,
          scope: await TelemetryReadAccess.getScope(
            ExceptionInstance,
            databaseProps,
          ),
        });

      const hasMore: boolean = list.length > limit;

      if (hasMore) {
        list.length = limit;
      }

      return Response.sendEntityArrayResponse(
        req,
        res,
        list,
        new PositiveNumber(skip + list.length + (hasMore ? 1 : 0)),
        ExceptionInstance,
        { hasMore },
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Profile Trace Presence Endpoint ---

router.post(
  "/telemetry/profiles/trace-presence",
  ...requireProfileReadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      const body: JSONObject = req.body as JSONObject;

      const traceId: string | undefined =
        body["traceId"] && typeof body["traceId"] === "string"
          ? (body["traceId"] as string)
          : undefined;

      if (!traceId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("traceId is required"),
        );
      }

      const spanIds: Array<string> | undefined = Array.isArray(body["spanIds"])
        ? (body["spanIds"] as Array<string>).filter(
            (s: unknown): s is string => {
              return typeof s === "string" && s.length > 0;
            },
          )
        : undefined;

      const parseOptionalTraceDate: (value: unknown) => Date | undefined = (
        value: unknown,
      ): Date | undefined => {
        if (typeof value !== "string" || !value.trim()) {
          return undefined;
        }
        const parsed: Date = OneUptimeDate.fromString(value);
        return isNaN(parsed.getTime()) ? undefined : parsed;
      };

      const startTime: Date | undefined = parseOptionalTraceDate(
        body["startTime"],
      );
      const endTime: Date | undefined = parseOptionalTraceDate(body["endTime"]);

      const result: TracePresenceResult =
        await ProfileAggregationService.getTracePresence({
          projectId: databaseProps.tenantId,
          traceId,
          ...(spanIds !== undefined && spanIds.length > 0 && { spanIds }),
          ...(startTime !== undefined && { startTime }),
          ...(endTime !== undefined && { endTime }),
          ...(await getProfileServiceFilter(
            ProfileSample,
            databaseProps,
            undefined,
          )),
        });

      return Response.sendJsonObjectResponse(req, res, {
        sampleCount: result.sampleCount,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * ---------------------------------------------------------------------
 * Session replay playback
 * ---------------------------------------------------------------------
 *
 * These routes are the ONLY reader of RumSessionV1 / RumSessionChunkV1:
 * both analytics models deliberately omit `crudApiPath`, so there is no
 * generic CRUD surface for them and ModelPermission is NEVER invoked on
 * this path.
 *
 * That has a consequence which is easy to get wrong and expensive to get
 * wrong: the `payload` column's own read ACL and the narrower ACL on
 * `identifiedUserLabel` are, on their own, decorative here. Nothing
 * enforces them unless this file does. Hence a dedicated guard rather
 * than createTelemetryReadAccessGuard above, whose OR-list already
 * contains ProjectMember, Viewer and TelemetryViewer - reusing it would
 * let every read-only member of a project watch recordings of that
 * project's real end users, which is precisely the outcome the design
 * rejected.
 *
 * Declared before the route registrations below for the same
 * temporal-dead-zone reason the guards at the top of this file are.
 */

/*
 * Listing sessions. Mirrors RumSession's table-level read ACL exactly:
 * knowing WHICH sessions errored is triage.
 *
 * Including the PAYLOAD permission, which that ACL also carries and this
 * guard used to omit. Watching implies listing: the payload routes authorize
 * on ReadRumSessionReplayPayload alone, so a role granted only "Watch
 * Session Replays" could play back any session whose id it was handed while
 * being 401'd on the list, the manifest and the exception page's replay card
 * - an incoherent grant rather than a safer one, and exactly what
 * RumSession's own comment says the ACL exists to prevent.
 */
/*
 * Each session replay list here takes RUM's levels where the project-wide
 * roles are on it (Types/Product/ProductLevels), as RumSession's and
 * RumSessionChunk's own lists do: RUM Admin wherever Project Admin is.
 */
const requireSessionReplayListAccess: Array<RequestHandler> = [
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: withProductLevelsOf({
      products: [ProductKey.Rum],
      permissions: [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.TelemetryAdmin,
        Permission.ReadRumSessionReplay,
        Permission.ReadRumSessionReplayPayload,
      ],
    }),
  }),
];

/*
 * Watching a session. Deliberately a strict subset of the list guard's
 * audience: reading a recording of a real person's screen is a further
 * disclosure over knowing that their session went wrong. Mirrors the
 * `payload` column ACL on RumSessionChunk.
 */
const requireSessionReplayPayloadAccess: Array<RequestHandler> = [
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: withProductLevelsOf({
      products: [ProductKey.Rum],
      permissions: [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.TelemetryAdmin,
        Permission.ReadRumSessionReplayPayload,
      ],
    }),
  }),
];

/* The permission list each guard above enforces, reused for label scope. */
const SESSION_REPLAY_LIST_PERMISSIONS: Array<Permission> = withProductLevelsOf({
  products: [ProductKey.Rum],
  permissions: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.TelemetryAdmin,
    Permission.ReadRumSessionReplay,
    /*
     * Watching implies listing.
     *
     * RumSession's own table read ACL contains this permission for a reason it
     * states outright: a role granted only the watch permission could fetch
     * payloads (the payload routes authorize on it alone) while being 401'd on
     * the manifest and the list - an incoherent grant rather than a safer one.
     * Leaving it out here meant a support-engineer role built from "Watch
     * Session Replays" + "Read RUM Application" - the natural pairing, and the
     * one the permission's own description suggests - got a permission error
     * on the session list and a silently missing "Watch what the user saw"
     * card on every exception page.
     */
    Permission.ReadRumSessionReplayPayload,
  ],
});

/*
 * The optional audit-table enrichment must admit an audit-only reviewer so a
 * 403 from the shared browser API does not navigate them away from the audit
 * page. The handler still returns metadata only after a separate LIST-scope
 * check for the resolved application; audit access alone receives an empty,
 * successful response.
 */
const SESSION_REPLAY_SUMMARY_PERMISSIONS: Array<Permission> = [
  ...SESSION_REPLAY_LIST_PERMISSIONS,
  Permission.ReadRumSessionReplayAudit,
];

const requireSessionReplaySummaryAccess: Array<RequestHandler> = [
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: SESSION_REPLAY_SUMMARY_PERMISSIONS,
  }),
];

/*
 * Resolving a session id to its application, for the replay links on the
 * log, span and exception surfaces. Those surfaces are open to every
 * telemetry reader, most of whom hold no replay grant, so this guard admits
 * the telemetry read tiers as well as the session-list permissions: a 422
 * here would reject the Dashboard's lookup on every row a Viewer expands,
 * and a rejection is the one answer that lookup does not cache.
 *
 * The guard is not what protects the data. The handler resolves the
 * caller's session-list label scope and filters every row to it, so a
 * caller holding no list grant reaches no application and receives an
 * empty success - the same fail-closed shape /summaries gives an audit-only
 * reviewer. It projects only what /list already shows to a list-capable
 * caller: the application and the start time.
 */
const SESSION_REPLAY_RESOLVE_PERMISSIONS: Array<Permission> = [
  ...SESSION_REPLAY_LIST_PERMISSIONS,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.TelemetryMember,
  Permission.TelemetryViewer,
  Permission.ReadTelemetryServiceLog,
  Permission.ReadTelemetryServiceTraces,
  Permission.ReadTelemetryException,
];

const requireSessionReplayResolveAccess: Array<RequestHandler> = [
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: SESSION_REPLAY_RESOLVE_PERMISSIONS,
  }),
];

const SESSION_REPLAY_PAYLOAD_PERMISSIONS: Array<Permission> =
  withProductLevelsOf({
    products: [ProductKey.Rum],
    permissions: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.TelemetryAdmin,
      Permission.ReadRumSessionReplayPayload,
    ],
  });

/*
 * The raw end-user identifier carries its own narrower ACL on the model
 * (no TelemetryAdmin): knowing that *a* user had a bad session is triage,
 * knowing *which named person* is a further disclosure again.
 */
const SESSION_REPLAY_IDENTITY_PERMISSIONS: Array<Permission> =
  withProductLevelsOf({
    products: [ProductKey.Rum],
    permissions: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ReadRumSessionReplayPayload,
    ],
  });

/*
 * The sentence that tells a caller without SESSION_REPLAY_IDENTITY_PERMISSIONS
 * what to ask for, naming the grant by the title the roles screen shows
 * ("Watch Session Replays"), never a "session replay identity permission"
 * a project admin cannot find there.
 */
const ASK_FOR_SESSION_REPLAY_IDENTITY: string = `Ask a Project Admin for the "${PermissionHelper.getTitle(
  Permission.ReadRumSessionReplayPayload,
)}" permission.`;

/*
 * Whose session replays the caller may read under a set of permissions: the
 * RUM applications their grants reach, by the rule every telemetry read
 * follows (TelemetryReadAccess.getScopeForPermissions) - a grant that
 * reaches the whole project reads every application, a label grant the
 * applications carrying its labels, an Owned grant the applications the
 * caller or one of their teams owns, and a block with labels takes away the
 * applications carrying them. A block with no labels on any of the
 * permissions refuses.
 *
 * Asked with the route's own permission list rather than through
 * RumApplicationService with the caller's props on purpose:
 * RumApplication's own read ACL requires ReadRumApplication / ProjectMember
 * / Viewer, none of which a narrowly-scoped session-replay reviewer
 * necessarily holds, so going through it would deny legitimate callers.
 */
type SessionReplayScopeFunction = (
  databaseProps: DatabaseCommonInteractionProps,
  permissions: Array<Permission>,
) => Promise<TelemetryReadScope>;

const getSessionReplayScope: SessionReplayScopeFunction = async (
  databaseProps: DatabaseCommonInteractionProps,
  permissions: Array<Permission>,
): Promise<TelemetryReadScope> => {
  return await TelemetryReadAccess.getScopeForPermissions({
    props: databaseProps,
    permissions: permissions,
    // A recording belongs to the RUM application that captured it.
    resourceTypes: ["RumApplication"],
    recordName: "session replays",
  });
};

/*
 * Plan gate for the replay reads.
 *
 * Both replay models declare tableBillingAccessControl.read =
 * PlanType.Growth, and that declaration is enforced by ModelPermission -
 * which is never invoked on this path, because neither model has a
 * crudApiPath. Exactly the same trap as the permission ACLs above, so it
 * gets the same treatment: the declaration is read off the model and
 * applied here rather than being left decorative.
 */
type AssertSessionReplayPlanFunction = (
  databaseProps: DatabaseCommonInteractionProps,
) => void;

const assertSessionReplayPlan: AssertSessionReplayPlanFunction = (
  databaseProps: DatabaseCommonInteractionProps,
): void => {
  if (!IsBillingEnabled || !databaseProps.currentPlan) {
    return;
  }

  const requiredPlan: PlanType | null = new RumSession().getReadBillingPlan();

  if (!requiredPlan) {
    return;
  }

  if (
    !SubscriptionPlan.isFeatureAccessibleOnCurrentPlan(
      requiredPlan,
      databaseProps.currentPlan,
      getAllEnvVars(),
    )
  ) {
    throw new PaymentRequiredException(
      `Please upgrade your plan to ${requiredPlan} to access session replay.`,
    );
  }
};

/*
 * Confirm the caller may reach this RUM application.
 *
 * `rumApplicationId` must always be the value resolved from the session
 * header server-side, never one taken from the request body - taking it
 * from the body would make the check circular and let anyone name an
 * application they do happen to have access to while reading a session
 * from one they do not.
 *
 * The application is loaded as root and checked against the caller's
 * scope here rather than through the ORM with the caller's props, because
 * the caller may legitimately hold no RumApplication read permission at
 * all (see the note on getSessionReplayScope). Project scope is already
 * guaranteed: the header row was fetched with `WHERE projectId =
 * <tenantId>`, so the id cannot come from another project.
 */
type IsApplicationInSessionReplayScopeFunction = (data: {
  databaseProps: DatabaseCommonInteractionProps;
  permissions: Array<Permission>;
  application: RumApplication;
}) => Promise<boolean>;

const isApplicationInSessionReplayScope: IsApplicationInSessionReplayScopeFunction =
  async (data: {
    databaseProps: DatabaseCommonInteractionProps;
    permissions: Array<Permission>;
    application: RumApplication;
  }): Promise<boolean> => {
    const application: RumApplication = data.application;

    if (!application.id) {
      return false;
    }

    /*
     * Decided from the application itself - its labels, which the
     * short-lived cache below holds with it, and its owners, looked up only
     * for an Owned grant - by the rule every telemetry read follows
     * (TelemetryReadAccess), so a page of playback asks nothing of the
     * database for a decision it can make from what it already has.
     */
    return await TelemetryReadAccess.isResourceReadableForPermissions({
      props: data.databaseProps,
      permissions: data.permissions,
      resourceTypes: ["RumApplication"],
      recordName: "session replays",
      resource: {
        id: application.id.toString(),
        labelIds: (application.labels || [])
          .map((label: Label): string => {
            return label.id ? label.id.toString() : "";
          })
          .filter((labelId: string): boolean => {
            return labelId.length > 0;
          }),
        getOwners: (): Promise<RumApplicationOwners> => {
          return getRumApplicationOwners(application);
        },
      },
    });
  };

/*
 * Returns the application so callers that need its labels for a second,
 * narrower decision (the identity column) do not have to load it twice.
 */
/*
 * Process-local memory of what the two playback hot paths re-derive on
 * every call: which application a session belongs to (a ClickHouse GROUP
 * BY over the header table) and which labels that application carries (a
 * Postgres lookup). A 480-chunk session is 60 chunk pages, and a live
 * player heartbeats every 15s; without this every one of those paid both
 * lookups again for an answer that had not changed.
 *
 * What is cached is the DATA, never the decision: the label intersection
 * is recomputed against the caller's current permissions on every
 * request, so a revoked grant takes effect immediately. A label edit on
 * the application, or a header re-resolution, lags by at most the TTL -
 * the same lag the ingest gate's policy cache already accepts. The
 * manifest route always resolves fresh (a live session's header changes)
 * and refills the entries the chunk and heartbeat routes then read.
 */
const SESSION_REPLAY_AUTHORIZATION_CACHE_TTL_MS: number = 30 * 1000;
const MAX_SESSION_REPLAY_AUTHORIZATION_CACHE_ENTRIES: number = 2000;

interface CachedRumApplication {
  application: RumApplication;
  expiresAt: number;
}

interface CachedSessionHeader {
  header: SessionReplaySessionHeader;
  expiresAt: number;
}

const rumApplicationCache: OldestKeyMap<string, CachedRumApplication> =
  new OldestKeyMap<string, CachedRumApplication>();
const sessionHeaderCache: OldestKeyMap<string, CachedSessionHeader> =
  new OldestKeyMap<string, CachedSessionHeader>();

type BoundedCacheSetFunction = <TValue>(
  map: OldestKeyMap<string, TValue>,
  key: string,
  value: TValue,
) => void;

const boundedCacheSet: BoundedCacheSetFunction = <TValue>(
  map: OldestKeyMap<string, TValue>,
  key: string,
  value: TValue,
): void => {
  if (
    map.size >= MAX_SESSION_REPLAY_AUTHORIZATION_CACHE_ENTRIES &&
    !map.has(key)
  ) {
    const oldest: string | undefined = map.oldestKey();

    if (oldest !== undefined) {
      map.delete(oldest);
    }
  }

  map.delete(key);
  map.set(key, value);
};

type LoadRumApplicationForAccessFunction = (data: {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  allowCached: boolean;
}) => Promise<RumApplication | null>;

const loadRumApplicationForAccess: LoadRumApplicationForAccessFunction =
  async (data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    allowCached: boolean;
  }): Promise<RumApplication | null> => {
    const cacheKey: string = `${data.projectId.toString()}:${data.rumApplicationId.toString()}`;

    if (data.allowCached) {
      const cached: CachedRumApplication | undefined =
        rumApplicationCache.get(cacheKey);

      if (cached && cached.expiresAt > Date.now()) {
        return cached.application;
      }
    }

    const application: RumApplication | null =
      await RumApplicationService.findOneBy({
        query: {
          _id: data.rumApplicationId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          labels: {
            _id: true,
          },
          /*
           * How long product analytics keeps the application (issue #6626):
           * its reads' longest range, and the months its pages say.
           */
          productAnalyticsRetentionInMonths: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (application) {
      boundedCacheSet(rumApplicationCache, cacheKey, {
        application: application,
        expiresAt: Date.now() + SESSION_REPLAY_AUTHORIZATION_CACHE_TTL_MS,
      });
    }

    return application;
  };

/*
 * The users and teams that own a RUM application, for an Owned grant's
 * decision. Looked up the first time a decision needs them and kept with
 * the application object - which the cache above holds for its TTL - so a
 * playback looks them up once, not once per page.
 */
interface RumApplicationOwners {
  userIds: Array<string>;
  teamIds: Array<string>;
}

const rumApplicationOwners: WeakMap<
  RumApplication,
  Promise<RumApplicationOwners>
> = new WeakMap<RumApplication, Promise<RumApplicationOwners>>();

type GetRumApplicationOwnersFunction = (
  application: RumApplication,
) => Promise<RumApplicationOwners>;

const getRumApplicationOwners: GetRumApplicationOwnersFunction = (
  application: RumApplication,
): Promise<RumApplicationOwners> => {
  return PromiseCache.lookUpOnce(
    rumApplicationOwners,
    application,
    (): Promise<RumApplicationOwners> => {
      /*
       * Through the owner table registry, as an Owned grant's scope reads
       * every application's owners (TelemetryReadAccess.getResourceOwners).
       */
      return TelemetryReadAccess.getResourceOwners({
        resourceType: "RumApplication",
        resourceId: new ObjectID(application.id!.toString()),
      });
    },
  );
};

type AssertSessionReplayApplicationAccessFunction = (data: {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  databaseProps: DatabaseCommonInteractionProps;
  permissions: Array<Permission>;
  /* Serve the application's labels from the short-lived cache. */
  allowCached?: boolean | undefined;
}) => Promise<RumApplication>;

const assertSessionReplayApplicationAccess: AssertSessionReplayApplicationAccessFunction =
  async (data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    databaseProps: DatabaseCommonInteractionProps;
    permissions: Array<Permission>;
    allowCached?: boolean | undefined;
  }): Promise<RumApplication> => {
    /*
     * A block with no labels on these permissions refuses before anything
     * is looked up; a grant over the whole project with no block with
     * labels reads every application.
     */
    const readsEveryApplication: boolean =
      TelemetryReadAccess.readsEveryResourceForPermissions({
        props: data.databaseProps,
        permissions: data.permissions,
        recordName: "session replays",
      });

    const application: RumApplication | null =
      await loadRumApplicationForAccess({
        projectId: data.projectId,
        rumApplicationId: data.rumApplicationId,
        allowCached: data.allowCached === true,
      });

    /*
     * An application that does not exist in this project is refused the
     * same way an out-of-scope one is, so the endpoint cannot be used to
     * probe which application ids exist elsewhere.
     */
    if (!application) {
      throw new NotAuthorizedException(
        "You do not have access to session replays for this application.",
      );
    }

    if (
      !readsEveryApplication &&
      !(await isApplicationInSessionReplayScope({
        databaseProps: data.databaseProps,
        permissions: data.permissions,
        application: application,
      }))
    ) {
      throw new NotAuthorizedException(
        "You do not have access to session replays for this application.",
      );
    }

    return application;
  };

/*
 * May the caller see the RAW end-user identifier for THIS application?
 *
 * Holding the identity permission somewhere in the project is not enough.
 * identifiedUserLabel carries the narrowest ACL in the schema, and a
 * caller can legitimately hold ReadRumSessionReplay unscoped (so the list
 * route admits them for every application) while their
 * ReadRumSessionReplayPayload grant is scoped to a single label. Checking
 * only the permission name would hand them named end users for every
 * application in the project.
 */
/*
 * Whether a failed scope decision is the scope refusing (a block with no
 * labels, a permission row the rule cannot read) rather than the lookup
 * behind it failing: only a refusal becomes "not allowed" for an optional
 * column or listing.
 */
type IsSessionReplayScopeRefusalFunction = (err: unknown) => boolean;

const isSessionReplayScopeRefusal: IsSessionReplayScopeRefusalFunction = (
  err: unknown,
): boolean => {
  return (
    err instanceof NotAuthorizedException || err instanceof BadDataException
  );
};

type CanReadIdentifiedUserLabelFunction = (data: {
  databaseProps: DatabaseCommonInteractionProps;
  application: RumApplication;
}) => Promise<boolean>;

const canReadIdentifiedUserLabel: CanReadIdentifiedUserLabelFunction =
  async (data: {
    databaseProps: DatabaseCommonInteractionProps;
    application: RumApplication;
  }): Promise<boolean> => {
    try {
      return await isApplicationInSessionReplayScope({
        databaseProps: data.databaseProps,
        permissions: SESSION_REPLAY_IDENTITY_PERMISSIONS,
        application: data.application,
      });
    } catch (err: unknown) {
      /*
       * A block refuses the identity grant. For an optional column the right
       * answer is to omit the column, not to fail the whole listing the
       * caller is otherwise entitled to. Anything else - the owners'
       * lookup failing - is an error, not an answer.
       */
      if (isSessionReplayScopeRefusal(err)) {
        return false;
      }
      throw err;
    }
  };

type CanReadSessionReplayListMetadataFunction = (data: {
  databaseProps: DatabaseCommonInteractionProps;
  application: RumApplication;
}) => Promise<boolean>;

/*
 * Audit-only roles may load the summaries route so the optional request can
 * fail closed without a browser-wide forbidden redirect. They still must not
 * gain the session-list metadata this endpoint projects. Re-evaluate the
 * list scope against the already-resolved application and turn unsupported
 * scope shapes into "no metadata" rather than an authorization error.
 */
const canReadSessionReplayListMetadata: CanReadSessionReplayListMetadataFunction =
  async (data: {
    databaseProps: DatabaseCommonInteractionProps;
    application: RumApplication;
  }): Promise<boolean> => {
    try {
      return await isApplicationInSessionReplayScope({
        databaseProps: data.databaseProps,
        permissions: SESSION_REPLAY_LIST_PERMISSIONS,
        application: data.application,
      });
    } catch (err: unknown) {
      if (isSessionReplayScopeRefusal(err)) {
        return false;
      }
      throw err;
    }
  };

/*
 * The applications a caller may reach, for the project-wide reads that have
 * no single application to authorize against (resolving session ids, the
 * sessions an exception was seen in).
 */
interface AccessibleRumApplications {
  /*
   * null: every application of the project (less excludedApplicationIds).
   * An empty list: none at all, which must return no rows rather than
   * everything.
   */
  applicationIds: Array<ObjectID> | null;
  // The applications a block with labels takes away, whatever else holds.
  excludedApplicationIds: Array<ObjectID>;
}

type ResolveAccessibleRumApplicationIdsFunction = (data: {
  databaseProps: DatabaseCommonInteractionProps;
  permissions: Array<Permission>;
}) => Promise<AccessibleRumApplications>;

/*
 * The caller's session replay scope as application ids: a label or Owned
 * grant names the applications it reaches, a grant that reaches the whole
 * project reads every application, and a block with labels takes the
 * applications carrying them away - passed on as an exclusion, so nothing
 * has to list the project's applications to apply it.
 */
const resolveAccessibleRumApplicationIds: ResolveAccessibleRumApplicationIdsFunction =
  async (data: {
    databaseProps: DatabaseCommonInteractionProps;
    permissions: Array<Permission>;
  }): Promise<AccessibleRumApplications> => {
    const scope: TelemetryReadScope = await getSessionReplayScope(
      data.databaseProps,
      data.permissions,
    );

    const readableIds: Array<string> | null =
      TelemetryReadScopeUtil.getReadableIds(scope);

    return {
      applicationIds:
        readableIds === null
          ? null
          : readableIds.map((id: string): ObjectID => {
              return new ObjectID(id);
            }),
      excludedApplicationIds: TelemetryReadScopeUtil.getBlockedIds(scope).map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      ),
    };
  };

interface AuthorizedSession {
  header: SessionReplaySessionHeader;
  /*
   * The RumApplication the header was authorized against, with its
   * labels, so a caller that needs a second, narrower decision (the
   * identity columns) does not load it again.
   */
  application: RumApplication;
}

/*
 * Why a sessionId has no playable header. Each answer carries a
 * different code word in its message so a client can tell them apart
 * without parsing prose, and each is a 404: the id was well-formed, there
 * is simply nothing at it.
 */
const GENERIC_MISSING_SESSION_MESSAGE: string =
  "not-found: No session replay exists with this id in this project.";

/*
 * May this caller be told anything specific about a recording belonging to
 * the named application?
 *
 * Deliberately NOT assertSessionReplayApplicationAccess: this runs on the
 * path where the header row is already gone, so the application row may
 * legitimately be gone with it, and an unrestricted caller (a project
 * owner, or anyone holding an unscoped payload grant) must not lose the
 * "expired on <date>" answer because of a deleted application. Only a
 * label-scoped caller needs the row, and for them a row that cannot be
 * loaded is refused.
 */
type IsApplicationInSessionReplayScopeByIdFunction = (data: {
  projectId: ObjectID;
  rumApplicationId: string;
  databaseProps: DatabaseCommonInteractionProps;
}) => Promise<boolean>;

const isApplicationInSessionReplayScopeById: IsApplicationInSessionReplayScopeByIdFunction =
  async (data: {
    projectId: ObjectID;
    rumApplicationId: string;
    databaseProps: DatabaseCommonInteractionProps;
  }): Promise<boolean> => {
    try {
      if (
        TelemetryReadAccess.readsEveryResourceForPermissions({
          props: data.databaseProps,
          permissions: SESSION_REPLAY_PAYLOAD_PERMISSIONS,
          recordName: "session replays",
        })
      ) {
        return true;
      }
    } catch {
      /* A refused grant is refused here too, never widened. */
      return false;
    }

    if (!ObjectID.isValidUUID(data.rumApplicationId)) {
      return false;
    }

    const application: RumApplication | null =
      await loadRumApplicationForAccess({
        projectId: data.projectId,
        rumApplicationId: new ObjectID(data.rumApplicationId),
        allowCached: true,
      });

    if (!application) {
      return false;
    }

    try {
      return await isApplicationInSessionReplayScope({
        databaseProps: data.databaseProps,
        permissions: SESSION_REPLAY_PAYLOAD_PERMISSIONS,
        application: application,
      });
    } catch {
      return false;
    }
  };

/*
 * A session id the header read did not find, and what the expired-header
 * read said about it, kept for the same 30 s as a found header (#12252).
 *
 * A miss used to be read again on every request. The header read probes
 * the session-id bloom index of every granule the project or application
 * has in retention. The expired-header read then does the same without
 * the retention filter, over everything the TTL has not yet dropped. The
 * player polls an unfinalized session's manifest every 30 s and keeps
 * polling through every failure. So a session erased while someone
 * watches it was read twice a minute, both reads, for as long as the tab
 * stayed open. A bad link that is reloaded or shared, or the manifest,
 * chunk and viewer reads one page makes, repeated them too.
 *
 * What is kept is the DATA, never the answer. explainMissingSession still
 * checks the caller's scope and the erasure tombstone on every request, so
 * a caller outside the application's scope is told nothing more, and an
 * erasure since is reported at once. The cost is that a header landing
 * after a miss is found up to 30 s late. Players open sessions that a
 * list or a link has just found, so in practice that means a recording
 * uploaded days late from a device's offline queue. A failed read is
 * never kept, nor an id refused as ambiguous. Misses have a map of their
 * own, so ids nobody recorded cannot push found headers out.
 *
 * The miss is kept for the manifest too, though the manifest reads found
 * headers fresh. The manifest poll is the read a stale tab repeats, and
 * a miss has no live header to be stale about.
 */
interface CachedMissingSession {
  expired: SessionReplayExpiredSessionInfo | null;
  expiresAt: number;
}

const missingSessionCache: OldestKeyMap<string, CachedMissingSession> =
  new OldestKeyMap<string, CachedMissingSession>();

type ExplainMissingSessionFunction = (data: {
  projectId: ObjectID;
  sessionId: string;
  // What getExpiredSessionInfo answered for this id, read or kept.
  expired: SessionReplayExpiredSessionInfo | null;
  databaseProps: DatabaseCommonInteractionProps;
}) => Promise<NotFoundException>;

const explainMissingSession: ExplainMissingSessionFunction = async (data: {
  projectId: ObjectID;
  sessionId: string;
  expired: SessionReplayExpiredSessionInfo | null;
  databaseProps: DatabaseCommonInteractionProps;
}): Promise<NotFoundException> => {
  /*
   * The expired header is resolved FIRST, and not because it is the more
   * likely answer: it is the only lookup that names an application, and
   * nothing specific may be disclosed until that application has been
   * authorized.
   *
   * The expiry answer carries the recording's existence, when it started
   * and what retention the owning application runs. Answered before the
   * access check - which is where it used to sit, since this runs on the
   * path where getSessionHeader found nothing to authorize AGAINST - it let
   * a label-scoped reviewer probe session ids and learn all three for
   * applications outside their scope. That is precisely the existence
   * probing assertSessionReplayApplicationAccess refuses "the same way" for
   * a session that DOES exist.
   *
   * This read is deliberately retention-free (an expired row is the whole
   * point), so it is the one place a scope check has to be written out by
   * hand rather than inherited from resolveAuthorizedSession. The caller
   * reads it (or finds it kept, see missingSessionCache), and the check
   * below runs either way.
   */
  const expired: SessionReplayExpiredSessionInfo | null = data.expired;

  if (expired && expired.rumApplicationId) {
    if (
      !(await isApplicationInSessionReplayScopeById({
        projectId: data.projectId,
        rumApplicationId: expired.rumApplicationId,
        databaseProps: data.databaseProps,
      }))
    ) {
      return new NotFoundException(GENERIC_MISSING_SESSION_MESSAGE);
    }
  }

  /*
   * Erasure is checked only once the caller is entitled to a specific
   * answer. An erased session may still have a header row until the
   * ClickHouse mutation lands, and "expired" would be the wrong story for
   * a recording that was deliberately destroyed - so it is reported ahead
   * of expiry. The tombstone throws when Redis cannot answer; that is a
   * "cannot tell", which falls through to the header-based answers.
   */
  let isErased: boolean = false;

  try {
    isErased = await isSessionErased({
      projectId: data.projectId.toString(),
      sessionId: data.sessionId,
    });
  } catch {
    isErased = false;
  }

  if (isErased) {
    return new NotFoundException(
      "erased: This recording was erased by a data subject request and cannot be played back.",
    );
  }

  if (expired) {
    const retentionDays: number = Math.max(
      1,
      Math.round(
        (expired.expiresAt.getTime() - expired.startTime.getTime()) /
          (24 * 60 * 60 * 1000),
      ),
    );

    return new NotFoundException(
      `expired: This recording expired on ${expired.expiresAt.toISOString()} under the application's ${retentionDays}-day retention. Its session signals may still be available from logs, traces and exceptions.`,
    );
  }

  return new NotFoundException(GENERIC_MISSING_SESSION_MESSAGE);
};

/*
 * Resolve a caller-supplied sessionId to its header, scoped strictly to
 * the tenant, and authorize the owning application. Every payload-bearing
 * route funnels through this so the authorization decision exists in
 * exactly one place.
 */
type ResolveAuthorizedSessionFunction = (data: {
  projectId: ObjectID;
  sessionId: string;
  databaseProps: DatabaseCommonInteractionProps;
  /*
   * Disambiguator only (see getSessionHeader): which application's
   * recording to read when the same sessionId exists under several. The
   * application the resolved header names is what gets authorized, so a
   * caller cannot widen access by naming one.
   */
  rumApplicationId?: ObjectID | undefined;
  /*
   * Serve the header and the application's labels from the short-lived
   * caches. For the chunk and heartbeat hot paths; the manifest resolves
   * fresh so a live session's header is never stale for a poll.
   */
  allowCached?: boolean | undefined;
}) => Promise<AuthorizedSession>;

const resolveAuthorizedSession: ResolveAuthorizedSessionFunction =
  async (data: {
    projectId: ObjectID;
    sessionId: string;
    databaseProps: DatabaseCommonInteractionProps;
    rumApplicationId?: ObjectID | undefined;
    allowCached?: boolean | undefined;
  }): Promise<AuthorizedSession> => {
    const headerCacheKey: string = `${data.projectId.toString()}:${data.sessionId}:${
      data.rumApplicationId ? data.rumApplicationId.toString() : ""
    }`;

    let header: SessionReplaySessionHeader | null = null;

    if (data.allowCached) {
      const cached: CachedSessionHeader | undefined =
        sessionHeaderCache.get(headerCacheKey);

      if (cached && cached.expiresAt > Date.now()) {
        header = cached.header;
      }
    }

    if (!header) {
      // A miss is kept for every caller (see missingSessionCache).
      const missing: CachedMissingSession | undefined =
        missingSessionCache.get(headerCacheKey);

      if (missing && missing.expiresAt > Date.now()) {
        throw await explainMissingSession({
          projectId: data.projectId,
          sessionId: data.sessionId,
          expired: missing.expired,
          databaseProps: data.databaseProps,
        });
      }

      header = await SessionReplayReadService.getSessionHeader({
        projectId: data.projectId,
        sessionId: data.sessionId,
        rumApplicationId: data.rumApplicationId,
      });

      if (!header) {
        const expired: SessionReplayExpiredSessionInfo | null =
          await SessionReplayReadService.getExpiredSessionInfo({
            projectId: data.projectId,
            sessionId: data.sessionId,
            rumApplicationId: data.rumApplicationId,
          });

        boundedCacheSet(missingSessionCache, headerCacheKey, {
          expired: expired,
          expiresAt: Date.now() + SESSION_REPLAY_AUTHORIZATION_CACHE_TTL_MS,
        });

        throw await explainMissingSession({
          projectId: data.projectId,
          sessionId: data.sessionId,
          expired: expired,
          databaseProps: data.databaseProps,
        });
      }

      boundedCacheSet(sessionHeaderCache, headerCacheKey, {
        header: header,
        expiresAt: Date.now() + SESSION_REPLAY_AUTHORIZATION_CACHE_TTL_MS,
      });
    }

    const application: RumApplication =
      await assertSessionReplayApplicationAccess({
        projectId: data.projectId,
        rumApplicationId: new ObjectID(header.rumApplicationId),
        databaseProps: data.databaseProps,
        permissions: SESSION_REPLAY_PAYLOAD_PERMISSIONS,
        allowCached: data.allowCached,
      });

    return { header: header, application: application };
  };

/*
 * An optional application id off the body: absent or empty means "not
 * given", anything else must be a well-formed id.
 */
type ReadOptionalObjectIdFromBodyFunction = (
  body: JSONObject,
  key: string,
) => ObjectID | undefined;

const readOptionalObjectIdFromBody: ReadOptionalObjectIdFromBodyFunction = (
  body: JSONObject,
  key: string,
): ObjectID | undefined => {
  const value: unknown = body[key];

  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (typeof value !== "string" || !ObjectID.isValidUUID(value)) {
    throw new BadDataException(`${key} is not a valid id`);
  }

  return new ObjectID(value);
};

/*
 * Optional ISO timestamps off the body. A value that is present but does
 * not parse is a bad request, not an Invalid Date bound into ClickHouse
 * (which surfaces as a driver error and a 500).
 */
type ReadOptionalDateFromBodyFunction = (
  body: JSONObject,
  key: string,
) => Date | undefined;

const readOptionalDateFromBody: ReadOptionalDateFromBodyFunction = (
  body: JSONObject,
  key: string,
): Date | undefined => {
  const value: unknown = body[key];

  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (typeof value !== "string" && typeof value !== "number") {
    throw new BadDataException(`${key} must be an ISO-8601 timestamp`);
  }

  const parsed: Date =
    typeof value === "number"
      ? new Date(value)
      : OneUptimeDate.fromString(value);

  if (!Number.isFinite(parsed.getTime())) {
    throw new BadDataException(`${key} must be an ISO-8601 timestamp`);
  }

  return parsed;
};

/*
 * A page size off the body: absent means the default; present means a
 * positive integer, because `LIMIT 2.5` is a driver error and a 500.
 */
type ReadLimitFromBodyFunction = (
  body: JSONObject,
  defaultLimit: number,
  maxLimit: number,
) => number;

const readLimitFromBody: ReadLimitFromBodyFunction = (
  body: JSONObject,
  defaultLimit: number,
  maxLimit: number,
): number => {
  const value: unknown = body["limit"];

  if (value === undefined || value === null) {
    return defaultLimit;
  }

  if (typeof value !== "number" || !Number.isInteger(value) || value < 1) {
    throw new BadDataException(
      `limit must be a whole number between 1 and ${maxLimit}`,
    );
  }

  return Math.min(value, maxLimit);
};

/*
 * Object ids arrive as untrusted strings. They are always bound as query
 * parameters rather than interpolated, so a bad value cannot inject SQL -
 * but an object or a number would silently stringify to something like
 * "[object Object]" and match nothing, turning a client bug into a
 * confusing empty result instead of an error.
 *
 * The shape is checked as well as the type. ObjectID's constructor
 * validates nothing, so an arbitrary string reaches Postgres as a uuid
 * literal and ClickHouse as a String bound against a UUID column - both
 * of which raise a driver error and surface as a 500. A malformed id is a
 * bad request, not a server fault.
 */
type ReadObjectIdFromBodyFunction = (body: JSONObject, key: string) => ObjectID;

const readObjectIdFromBody: ReadObjectIdFromBodyFunction = (
  body: JSONObject,
  key: string,
): ObjectID => {
  const value: unknown = body[key];

  if (typeof value !== "string" || value.length === 0) {
    throw new BadDataException(`${key} is required`);
  }

  if (!ObjectID.isValidUUID(value)) {
    throw new BadDataException(`${key} is not a valid id`);
  }

  return new ObjectID(value);
};

type ReadSessionIdFromBodyFunction = (body: JSONObject) => string;

/*
 * A session id is 32 hex characters minted in the browser. The cap is
 * generous rather than exact - older recorders and hand-written API
 * callers exist - but it is a cap: an unbounded caller-supplied string
 * reaches ClickHouse as a bound parameter on a hot path.
 */
const readSessionIdFromBody: ReadSessionIdFromBodyFunction = (
  body: JSONObject,
): string => {
  const sessionId: unknown = body["sessionId"];

  if (typeof sessionId !== "string" || sessionId.length === 0) {
    throw new BadDataException("sessionId is required");
  }

  if (sessionId.length > MAX_SESSION_REPLAY_SESSION_ID_LENGTH) {
    throw new BadDataException(
      `sessionId must be at most ${MAX_SESSION_REPLAY_SESSION_ID_LENGTH} characters.`,
    );
  }

  return sessionId;
};

type ReadSessionIdsFromBodyFunction = (body: JSONObject) => Array<string>;

/*
 * The summaries and resolve routes accept one page of ids at a time.
 * Validate the raw array before de-duplicating it so repeated values cannot
 * be used to bypass the request-size ceiling, then preserve first-occurrence
 * order.
 */
const readSessionIdsFromBody: ReadSessionIdsFromBodyFunction = (
  body: JSONObject,
): Array<string> => {
  const value: unknown = body["sessionIds"];

  if (!Array.isArray(value) || value.length === 0) {
    throw new BadDataException("sessionIds must be a non-empty array");
  }

  if (value.length > MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE) {
    throw new BadDataException(
      `sessionIds must contain at most ${MAX_SESSION_REPLAY_SUMMARIES_BATCH_SIZE} ids`,
    );
  }

  const sessionIds: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  for (const sessionId of value) {
    if (typeof sessionId !== "string" || sessionId.length === 0) {
      throw new BadDataException("Every sessionId must be a non-empty string");
    }

    if (sessionId.length > MAX_SESSION_REPLAY_SESSION_ID_LENGTH) {
      throw new BadDataException(
        `Every sessionId must be at most ${MAX_SESSION_REPLAY_SESSION_ID_LENGTH} characters.`,
      );
    }

    if (!seen.has(sessionId)) {
      seen.add(sessionId);
      sessionIds.push(sessionId);
    }
  }

  return sessionIds;
};

/*
 * Caps on the list's filter inputs.
 *
 * Every array filter becomes an `IN (...)` inside a HAVING, which
 * ClickHouse evaluates per GROUP over the whole window - so the cost of a
 * request is the caller's array length times the number of sessions in
 * range. Uncapped, one request carrying tens of thousands of browser names
 * is a cheap denial of service against the list for any holder of the list
 * permission. The limits are far above any real UI: the filter panel
 * offers a couple of dozen browsers, and no session has more than a
 * handful of routes.
 *
 * Values are TRUNCATED and the array is SLICED rather than refused: an
 * over-long value simply cannot match anything a bounded column holds, so
 * a 400 would add nothing but a confusing error.
 */
const MAX_SESSION_REPLAY_FILTER_ARRAY_LENGTH: number = 50;
const MAX_SESSION_REPLAY_FILTER_VALUE_LENGTH: number = 256;

type ReadStringArrayFromBodyFunction = (
  body: JSONObject,
  key: string,
) => Array<string> | undefined;

const readStringArrayFromBody: ReadStringArrayFromBodyFunction = (
  body: JSONObject,
  key: string,
): Array<string> | undefined => {
  const value: unknown = body[key];

  if (!Array.isArray(value)) {
    return undefined;
  }

  const strings: Array<string> = [];

  for (const item of value) {
    if (typeof item !== "string" || item.length === 0) {
      continue;
    }

    strings.push(item.substring(0, MAX_SESSION_REPLAY_FILTER_VALUE_LENGTH));

    if (strings.length >= MAX_SESSION_REPLAY_FILTER_ARRAY_LENGTH) {
      break;
    }
  }

  return strings.length > 0 ? strings : undefined;
};

/*
 * A single bounded string filter off the body. Same reasoning as the array
 * cap above: the value is compared per group, and nothing a column holds
 * is longer than this.
 */
type ReadBoundedStringFromBodyFunction = (
  body: JSONObject,
  key: string,
) => string | undefined;

const readBoundedStringFromBody: ReadBoundedStringFromBodyFunction = (
  body: JSONObject,
  key: string,
): string | undefined => {
  const value: unknown = body[key];

  if (typeof value !== "string" || value.length === 0) {
    return undefined;
  }

  return value.substring(0, MAX_SESSION_REPLAY_FILTER_VALUE_LENGTH);
};

/*
 * The tag filter: a plain object of string pairs, each side bounded by the
 * same caps the ingest applied when it stored the map, so a filter can
 * never be longer than a value that could match it. Anything else reads
 * as "no tag filter".
 */
type ReadTagFilterFromBodyFunction = (
  filters: JSONObject,
) => Record<string, string> | undefined;

const readTagFilterFromBody: ReadTagFilterFromBodyFunction = (
  filters: JSONObject,
): Record<string, string> | undefined => {
  const value: unknown = filters["tags"];

  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const tags: Record<string, string> = {};
  let count: number = 0;

  for (const key of Object.keys(value as Record<string, unknown>)) {
    const entry: unknown = (value as Record<string, unknown>)[key];

    if (typeof entry !== "string" || key.length === 0) {
      continue;
    }

    if (count >= SESSION_REPLAY_MAX_TAG_KEYS) {
      break;
    }

    tags[key.substring(0, SESSION_REPLAY_MAX_TAG_KEY_LENGTH)] = entry.substring(
      0,
      SESSION_REPLAY_MAX_TAG_VALUE_LENGTH,
    );
    count++;
  }

  return count > 0 ? tags : undefined;
};

/*
 * Can this cursor's sortValue actually be bound into a query?
 *
 * parseSessionReplayListCursor only checks Number.isFinite, which admits
 * 1e300. For the startTime ordering that value becomes `new Date(1e300)` -
 * an Invalid Date, which renders as NaN text and is rejected by the
 * ClickHouse driver, so a crafted or corrupted cursor answered 500 instead
 * of the 400 the handler promises. For the aggregate orderings the value is
 * a count or a duration, and a negative one belongs to no page.
 */
type IsBindableCursorSortValueFunction = (
  cursor: SessionReplayListCursor,
  sortBy: SessionReplaySortBy,
) => boolean;

const isBindableCursorSortValue: IsBindableCursorSortValueFunction = (
  cursor: SessionReplayListCursor,
  sortBy: SessionReplaySortBy,
): boolean => {
  if (sortBy === "startTime") {
    return Number.isFinite(new Date(cursor.sortValue).getTime());
  }

  return cursor.sortValue >= 0;
};

// --- Session Replay List Endpoint ---

router.post(
  "/telemetry/rum/session-replay/list",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const rumApplicationId: ObjectID = readObjectIdFromBody(
        body,
        "rumApplicationId",
      );

      /*
       * The application id is caller-supplied here, which is safe only
       * because it is the thing being authorized rather than a lookup key
       * for something already authorized: a caller outside the label
       * scope is refused, and the query is tenant-pinned regardless.
       */
      const application: RumApplication =
        await assertSessionReplayApplicationAccess({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          databaseProps: databaseProps,
          permissions: SESSION_REPLAY_LIST_PERMISSIONS,
        });

      const startTime: Date =
        readOptionalDateFromBody(body, "startTime") ||
        OneUptimeDate.addRemoveDurationInDays(
          OneUptimeDate.getCurrentDate(),
          -7,
        );

      const endTime: Date =
        readOptionalDateFromBody(body, "endTime") ||
        OneUptimeDate.getCurrentDate();

      /*
       * An inverted window matches nothing, and an empty list with a 200
       * is exactly the answer a client cannot distinguish from "no
       * sessions" - so it is a 400 with the reason instead.
       */
      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must not be after endTime"),
        );
      }

      const limit: number = readLimitFromBody(
        body,
        DEFAULT_SESSION_REPLAY_LIST_LIMIT,
        MAX_SESSION_REPLAY_LIST_LIMIT,
      );

      const rawSortBy: unknown = body["sortBy"];

      if (
        rawSortBy !== undefined &&
        rawSortBy !== null &&
        (typeof rawSortBy !== "string" ||
          !(SESSION_REPLAY_SORT_BY_VALUES as ReadonlyArray<string>).includes(
            rawSortBy,
          ))
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `sortBy must be one of ${SESSION_REPLAY_SORT_BY_VALUES.join(", ")}.`,
          ),
        );
      }

      const sortBy: SessionReplaySortBy =
        typeof rawSortBy === "string"
          ? (rawSortBy as SessionReplaySortBy)
          : "startTime";

      /*
       * The narrower identity ACL, resolved BEFORE the filters are built.
       *
       * It is enforced by simply not naming the column in the SELECT - there
       * is no ModelPermission on this path to strip it after the fact - and
       * it is decided against the application already loaded by the access
       * check, so a caller whose identity grant is label-scoped elsewhere
       * does not get named end users here.
       *
       * It gates the identity FILTER as well as the column. Without that,
       * a caller deliberately denied the label could still ask "does
       * jane@example.com have sessions here" and read every other field of
       * the answer - a dictionary attack that de-anonymises the list one
       * candidate at a time, and hands back identifiedUserKey as a stable
       * pseudonym to join against the route filter. The permission sets are
       * genuinely different: SESSION_REPLAY_IDENTITY_PERMISSIONS excludes
       * TelemetryAdmin and ReadRumSessionReplay, both of which can list.
       */
      const includeIdentifiedUserLabel: boolean =
        await canReadIdentifiedUserLabel({
          databaseProps: databaseProps,
          application: application,
        });

      const rawFilters: JSONObject = (body["filters"] as JSONObject) || {};

      /*
       * A reference the server cannot hash must be a 400, never a filter
       * that quietly disappears. Dropping it would return the WHOLE
       * unfiltered list with a 200 - the caller sees every session in the
       * project and has no way to tell that the person they asked about was
       * not the one being answered about.
       */
      if (
        rawFilters["identifiedUserRef"] !== undefined &&
        !SessionReplayIdentity.isUsableUserRef(rawFilters["identifiedUserRef"])
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `identifiedUserRef must be a non-empty string of at most ${SESSION_REPLAY_MAX_USER_REF_LENGTH} characters.`,
          ),
        );
      }

      /*
       * "Every session from this browser". The visitor id is the
       * recorder's own random per-browser token, and the list already
       * hands it to every caller on every row, so - like the digest filter
       * below - it needs no identity gate: filtering by it discloses
       * nothing the caller does not have. But a value that is not one
       * (the shape is strict; there is no legitimate "almost" visitor id)
       * can match nothing, and a silently unfiltered list is the wrong
       * answer to that question too.
       */
      const rawVisitorId: unknown = rawFilters["visitorId"];

      if (
        rawVisitorId !== undefined &&
        rawVisitorId !== null &&
        !SessionIdentity.isVisitorId(rawVisitorId)
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "visitorId must be a 32-character lowercase hex visitor id.",
          ),
        );
      }

      /*
       * A filter the server understood but did not apply, named in the
       * response.
       *
       * The identity filter is gated on the narrower identity permission.
       * Dropping it silently is the dangerous half of that gate: the
       * request "show me jane@example.com's sessions" then answers 200 with
       * EVERY session in the application, and the caller has no way to tell
       * - least of all when the application has no sessions at all, where
       * even inspecting the rows cannot reveal it. A support engineer opens
       * the wrong recording, and each opening writes an audit row against a
       * real end user.
       *
       * Answered as data rather than as a 403 because the rest of the list
       * IS something the caller may read: the page renders the sessions and
       * says the filter was ignored, instead of failing outright.
       */
      const ignoredFilters: Array<string> = [];

      if (
        !includeIdentifiedUserLabel &&
        SessionReplayIdentity.isUsableUserRef(rawFilters["identifiedUserRef"])
      ) {
        ignoredFilters.push("identifiedUserRef");
      }

      const filters: SessionReplayListFilters = {
        ...(typeof rawFilters["hasError"] === "boolean" && {
          hasError: rawFilters["hasError"],
        }),
        ...(typeof rawFilters["hasFrustration"] === "boolean" && {
          hasFrustration: rawFilters["hasFrustration"],
        }),
        ...(typeof rawFilters["isFinalized"] === "boolean" && {
          isFinalized: rawFilters["isFinalized"],
        }),
        ...(readStringArrayFromBody(rawFilters, "triggerReasons") && {
          triggerReasons: readStringArrayFromBody(rawFilters, "triggerReasons"),
        }),
        ...(readStringArrayFromBody(rawFilters, "browserNames") && {
          browserNames: readStringArrayFromBody(rawFilters, "browserNames"),
        }),
        ...(readStringArrayFromBody(rawFilters, "osNames") && {
          osNames: readStringArrayFromBody(rawFilters, "osNames"),
        }),
        ...(readStringArrayFromBody(rawFilters, "deviceTypes") && {
          deviceTypes: readStringArrayFromBody(rawFilters, "deviceTypes"),
        }),
        ...(readStringArrayFromBody(rawFilters, "countryCodes") && {
          countryCodes: readStringArrayFromBody(rawFilters, "countryCodes"),
        }),
        /*
         * The caller sends the end-user reference their own page supplied -
         * the value the session list displays - and the server derives the
         * digest with the same per-project HMAC the ingest used. Hashing
         * here rather than in the browser is what keeps the derivation (and
         * the EncryptionSecret it is keyed on) server-side, and it is the
         * only reason this filter can match anything: the raw key is
         * displayed nowhere in the product, so a user had no way to obtain
         * the value the field used to demand.
         *
         * Gated on the identity permission, and validated above so an
         * unusable reference is a 400 rather than a silently unfiltered
         * list.
         *
         * Every key the reference has: while a rotation keeps
         * ENCRYPTION_SECRET_PREVIOUS, the person's sessions from before it
         * carry the key that secret made, and are theirs too (#13027).
         */
        ...(includeIdentifiedUserLabel &&
          SessionReplayIdentity.isUsableUserRef(
            rawFilters["identifiedUserRef"],
          ) && {
            identifiedUserKeys: SessionReplayIdentity.buildUserKeys({
              projectId: projectId,
              userRef: rawFilters["identifiedUserRef"] as string,
            }),
          }),
        /*
         * Still accepted, for API callers that already hold a digest (an
         * erasure workflow, a saved view). Ignored when a reference was also
         * sent, since the reference is the one a human typed. The digest is
         * not guessable and is already returned to every list-capable
         * caller, so it needs no identity gate of its own.
         */
        ...(readBoundedStringFromBody(rawFilters, "identifiedUserKey") &&
          !SessionReplayIdentity.isUsableUserRef(
            rawFilters["identifiedUserRef"],
          ) && {
            identifiedUserKeys: [
              readBoundedStringFromBody(
                rawFilters,
                "identifiedUserKey",
              ) as string,
            ],
          }),
        /* Validated above; not identity-gated, for the reason given there. */
        ...(SessionIdentity.isVisitorId(rawVisitorId) && {
          visitorId: rawVisitorId,
        }),
        ...(readBoundedStringFromBody(rawFilters, "route") && {
          route: readBoundedStringFromBody(rawFilters, "route"),
        }),
        /* One of the application's own signals, by name (issue #6443). */
        ...(readBoundedStringFromBody(rawFilters, "customSignalName") && {
          customSignalName: readBoundedStringFromBody(
            rawFilters,
            "customSignalName",
          ),
        }),
        ...(typeof rawFilters["minDurationMs"] === "number" &&
          Number.isFinite(rawFilters["minDurationMs"]) && {
            minDurationMs: rawFilters["minDurationMs"],
          }),
        ...(typeof rawFilters["hasIdentifiedUser"] === "boolean" && {
          hasIdentifiedUser: rawFilters["hasIdentifiedUser"],
        }),
        ...(typeof rawFilters["isPlayable"] === "boolean" && {
          isPlayable: rawFilters["isPlayable"],
        }),
        ...(typeof rawFilters["hasTraces"] === "boolean" && {
          hasTraces: rawFilters["hasTraces"],
        }),
        ...(typeof rawFilters["urlPrefix"] === "string" &&
          rawFilters["urlPrefix"].length > 0 && {
            urlPrefix: rawFilters["urlPrefix"].substring(
              0,
              SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH,
            ),
          }),
        ...(readTagFilterFromBody(rawFilters) && {
          tags: readTagFilterFromBody(rawFilters),
        }),
      };

      /*
       * Free text is the one predicate that cannot use an index: it is a
       * substring scan of every header in the window. The string cap
       * keeps each comparison cheap; the window cap keeps the number of
       * comparisons bounded, and is answered with its own message so the
       * list can say "narrow the range" rather than "no sessions".
       */
      const rawSearch: unknown = rawFilters["search"];

      if (rawSearch !== undefined && rawSearch !== null && rawSearch !== "") {
        if (typeof rawSearch !== "string") {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException("search must be a string"),
          );
        }

        if (rawSearch.length > SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(
              `search must be at most ${SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH} characters.`,
            ),
          );
        }

        const windowMs: number = endTime.getTime() - startTime.getTime();

        if (
          windowMs >
          SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS * 24 * 60 * 60 * 1000
        ) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(
              `Search covers at most ${SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS} days at a time. Narrow the range to search it.`,
            ),
          );
        }

        if (rawSearch.trim().length > 0) {
          filters.search = rawSearch.trim();
        }
      }

      /*
       * Both cursor shapes are accepted: the legacy {startTimeUnixMs,
       * sessionId} one an older Dashboard or a bookmark still sends (it
       * means "newest first"), and the sorted one. A cursor for a
       * different ordering than the one requested is refused by the
       * service rather than silently mis-paged.
       */
      const cursor: SessionReplayListCursor | null =
        body["cursor"] !== undefined && body["cursor"] !== null
          ? parseSessionReplayListCursor(body["cursor"])
          : null;

      if (
        body["cursor"] !== undefined &&
        body["cursor"] !== null &&
        (cursor === null || !isBindableCursorSortValue(cursor, sortBy))
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "cursor must be the nextCursor of a previous page.",
          ),
        );
      }

      const result: SessionReplayListResult =
        await SessionReplayReadService.listSessions({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          startTime: startTime,
          endTime: endTime,
          filters: filters,
          limit: limit,
          sortBy: sortBy,
          ...(cursor !== null && { cursor }),
          includeIdentifiedUserLabel: includeIdentifiedUserLabel,
        });

      /*
       * The legacy cursor shape is still EMITTED for the newest-first sort
       * so an older Dashboard keeps paging; every other sort emits the
       * generalised shape, which such a client never asks for.
       */
      const nextCursor: JSONObject | null = result.nextCursor
        ? sortBy === "startTime"
          ? {
              startTimeUnixMs: result.nextCursor.sortValue,
              sessionId: result.nextCursor.sessionId,
            }
          : {
              sortBy: result.nextCursor.sortBy,
              sortValue: result.nextCursor.sortValue,
              sessionId: result.nextCursor.sessionId,
            }
        : null;

      return Response.sendJsonObjectResponse(req, res, {
        sessions: result.sessions as unknown as JSONObject,
        nextCursor: nextCursor,
        /*
         * Always present, empty when everything asked for was applied, so a
         * client can read it without having to distinguish "no ignored
         * filters" from "an older server that never said".
         */
        ignoredFilters: ignoredFilters as unknown as JSONArray,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Summary Batch Endpoint ---

/*
 * Audit rows store only the session id. Resolve one page of those ids into
 * compact, non-identity session context. Audit-only callers receive an empty
 * success; session-list metadata is returned only after the resolved
 * application passes the list scope. The service performs one
 * application-pinned argMax query, so this route never turns an audit page
 * into an N+1 ClickHouse workload.
 */
router.post(
  "/telemetry/rum/session-replay/summaries",
  ...requireSessionReplaySummaryAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;
      const rumApplicationId: ObjectID = readObjectIdFromBody(
        body,
        "rumApplicationId",
      );
      const sessionIds: Array<string> = readSessionIdsFromBody(body);

      const application: RumApplication =
        await assertSessionReplayApplicationAccess({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          databaseProps: databaseProps,
          permissions: SESSION_REPLAY_SUMMARY_PERMISSIONS,
        });

      if (
        !(await canReadSessionReplayListMetadata({
          databaseProps: databaseProps,
          application: application,
        }))
      ) {
        return Response.sendJsonObjectResponse(req, res, { sessions: [] });
      }

      const sessions: Array<SessionReplaySummary> =
        await SessionReplayReadService.getSessionSummaries({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          sessionIds: sessionIds,
        });

      return Response.sendJsonObjectResponse(req, res, {
        sessions: sessions as unknown as JSONArray,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Resolve Endpoint ---

/*
 * Session id -> the application that recorded it, project-wide. A log line,
 * a span and an exception occurrence each carry a sessionId but not the RUM
 * application, and the player route needs both. RumSession has no
 * crudApiPath (see the note above the guards), so the Dashboard cannot ask
 * the generic analytics API; this is its one read for it.
 *
 * There is no application to assert access to - finding it is the point -
 * so the query is restricted to the applications the caller's session-list
 * labels reach, exactly as /for-exception is. A caller whose grant reaches
 * none gets an empty success without a query; an Owned-scoped grant is
 * refused, as on every other replay route. Ids recorded under more than one
 * application are left out rather than guessed (see resolveSessions).
 */
router.post(
  "/telemetry/rum/session-replay/resolve",
  ...requireSessionReplayResolveAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;
      const sessionIds: Array<string> = readSessionIdsFromBody(body);

      const accessibleApplications: AccessibleRumApplications =
        await resolveAccessibleRumApplicationIds({
          databaseProps: databaseProps,
          permissions: SESSION_REPLAY_LIST_PERMISSIONS,
        });

      const sessions: Array<SessionReplayResolvedSession> =
        await SessionReplayReadService.resolveSessions({
          projectId: projectId,
          sessionIds: sessionIds,
          accessibleRumApplicationIds: accessibleApplications.applicationIds,
          excludedRumApplicationIds:
            accessibleApplications.excludedApplicationIds,
        });

      return Response.sendJsonObjectResponse(req, res, {
        sessions: sessions as unknown as JSONArray,
        /*
         * The scope names the applications it reaches without listing the
         * project's applications, so the answer is never cut short.
         */
        isApplicationScopeTruncated: false,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Users Endpoint ---

/*
 * The cursor /users emits and accepts: the last row's "last seen" clock
 * and its group key as the tiebreak. A cursor that is present but not
 * this shape is a bad request rather than a driver error - a non-finite
 * or negative clock cannot be bound, and an unbounded key would reach
 * ClickHouse as a parameter on a per-group predicate. The EMPTY key is
 * valid: it is the anonymous bucket's own key, and that bucket can be the
 * last row of a page like any other.
 */
const MAX_SESSION_REPLAY_USERS_GROUP_KEY_LENGTH: number = 128;

type ParseSessionReplayUsersCursorFunction = (
  value: unknown,
) => SessionReplayUsersCursor | null;

const parseSessionReplayUsersCursor: ParseSessionReplayUsersCursorFunction = (
  value: unknown,
): SessionReplayUsersCursor | null => {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const row: JSONObject = value as JSONObject;
  const lastSeenUnixMs: unknown = row["lastSeenUnixMs"];
  const groupKey: unknown = row["groupKey"];

  if (
    typeof lastSeenUnixMs !== "number" ||
    !Number.isFinite(lastSeenUnixMs) ||
    lastSeenUnixMs < 0
  ) {
    return null;
  }

  if (
    typeof groupKey !== "string" ||
    groupKey.length > MAX_SESSION_REPLAY_USERS_GROUP_KEY_LENGTH
  ) {
    return null;
  }

  return { lastSeenUnixMs: lastSeenUnixMs, groupKey: groupKey };
};

/*
 * The session list rolled up by person - "who had trouble" where /list
 * answers "what happened". One row per identified user, one per linked
 * browser, and at most one anonymous bucket; see
 * SessionReplayReadService.listUsers for why it is its own read rather
 * than a client-side fold of a list page.
 *
 * Same guard, same prologue and same identity decision as /list: it
 * projects nothing the list does not, only grouped. The identity pair is
 * named at neither level of the statement unless canReadIdentifiedUserLabel
 * passes for the application the caller was just authorized against.
 */
router.post(
  "/telemetry/rum/session-replay/users",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const rumApplicationId: ObjectID = readObjectIdFromBody(
        body,
        "rumApplicationId",
      );

      /*
       * Caller-supplied, and safe for the reason it is on /list: it is
       * the thing being authorized, and the query is tenant-pinned
       * regardless.
       */
      const application: RumApplication =
        await assertSessionReplayApplicationAccess({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          databaseProps: databaseProps,
          permissions: SESSION_REPLAY_LIST_PERMISSIONS,
        });

      const startTime: Date =
        readOptionalDateFromBody(body, "startTime") ||
        OneUptimeDate.addRemoveDurationInDays(
          OneUptimeDate.getCurrentDate(),
          -7,
        );

      const endTime: Date =
        readOptionalDateFromBody(body, "endTime") ||
        OneUptimeDate.getCurrentDate();

      /* An inverted window matches nothing; say so rather than answer []. */
      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must not be after endTime"),
        );
      }

      const limit: number = readLimitFromBody(
        body,
        DEFAULT_SESSION_REPLAY_USERS_LIMIT,
        MAX_SESSION_REPLAY_USERS_LIMIT,
      );

      /*
       * Decided against the application the access check loaded, exactly
       * as on /list, and enforced by not naming the columns.
       */
      const includeIdentifiedUserLabel: boolean =
        await canReadIdentifiedUserLabel({
          databaseProps: databaseProps,
          application: application,
        });

      const cursor: SessionReplayUsersCursor | null | undefined =
        body["cursor"] !== undefined && body["cursor"] !== null
          ? parseSessionReplayUsersCursor(body["cursor"])
          : undefined;

      if (cursor === null) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "cursor must be the nextCursor of a previous page.",
          ),
        );
      }

      const result: SessionReplayUsersResult =
        await SessionReplayReadService.listUsers({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          startTime: startTime,
          endTime: endTime,
          limit: limit,
          ...(cursor !== undefined && { cursor }),
          includeIdentifiedUserLabel: includeIdentifiedUserLabel,
        });

      const nextCursor: JSONObject | null = result.nextCursor
        ? {
            lastSeenUnixMs: result.nextCursor.lastSeenUnixMs,
            groupKey: result.nextCursor.groupKey,
          }
        : null;

      return Response.sendJsonObjectResponse(req, res, {
        users: result.users as unknown as JSONObject,
        nextCursor: nextCursor,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * ---- Product analytics (issue #6444) ----
 *
 * Five reads behind a RUM application's Users and Sessions pages: who uses
 * the app (active, new, returning, signed-in, anonymous, dormant and total
 * users) and how their sessions go, from the session summaries
 * RumProductAnalyticsReadService reads.
 *
 * Reading them is listing sessions - who came, on what, for how long - so
 * every route carries /list's guard, plan gate and label-scoped application
 * check, and names a signed-in user's reference only where /list would:
 * canReadIdentifiedUserLabel for the application the caller was just
 * authorized against. Every value the body carries is checked here, so a
 * bad one is a 400 and never a driver error.
 */
interface ProductAnalyticsRequest {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  application: RumApplication;
  databaseProps: DatabaseCommonInteractionProps;
  body: JSONObject;
}

type ReadProductAnalyticsRequestFunction = (
  req: ExpressRequest,
) => Promise<ProductAnalyticsRequest>;

const readProductAnalyticsRequest: ReadProductAnalyticsRequestFunction = async (
  req: ExpressRequest,
): Promise<ProductAnalyticsRequest> => {
  const databaseProps: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  if (!databaseProps?.tenantId) {
    throw new BadDataException("Invalid Project ID");
  }

  assertSessionReplayPlan(databaseProps);

  const projectId: ObjectID = databaseProps.tenantId;
  const body: JSONObject = (req.body || {}) as JSONObject;
  const rumApplicationId: ObjectID = readObjectIdFromBody(
    body,
    "rumApplicationId",
  );

  const application: RumApplication =
    await assertSessionReplayApplicationAccess({
      projectId: projectId,
      rumApplicationId: rumApplicationId,
      databaseProps: databaseProps,
      permissions: SESSION_REPLAY_LIST_PERMISSIONS,
    });

  return {
    projectId: projectId,
    rumApplicationId: rumApplicationId,
    application: application,
    databaseProps: databaseProps,
    body: body,
  };
};

/*
 * A product analytics read, kept in the snapped-window cache the log, trace
 * and metric charts use (runWithTelemetryWindowCache, #12251): a reload of
 * the same page, or a second viewer of it, within the window's TTL reads
 * nothing from ClickHouse.
 *
 * Called only after readProductAnalyticsRequest has checked who may read
 * the application, and after every body value is checked, so a refusal is
 * never answered from the cache. The key holds everything the answer
 * depends on: the read, the project and application, the range (snapped to
 * the window's bucket) and the read's own values. None of these reads names
 * a person, so its answer is the same for everyone allowed to read the
 * application. People and person, which name signed-in users for some
 * readers only, are not kept.
 */
type KeepProductAnalyticsReadFunction = (data: {
  read: string;
  request: ProductAnalyticsRequest;
  range: { startTime: Date; endTime: Date };
  keyPayload: Record<string, unknown>;
  work: () => Promise<JSONObject>;
}) => Promise<JSONObject>;

const keepProductAnalyticsRead: KeepProductAnalyticsReadFunction =
  async (data: {
    read: string;
    request: ProductAnalyticsRequest;
    range: { startTime: Date; endTime: Date };
    keyPayload: Record<string, unknown>;
    work: () => Promise<JSONObject>;
  }): Promise<JSONObject> => {
    return await runWithTelemetryWindowCache({
      namespace: `rum-product-analytics-${data.read}`,
      projectId: data.request.projectId,
      startTime: data.range.startTime,
      endTime: data.range.endTime,
      keyPayload: {
        rumApplicationId: data.request.rumApplicationId.toString(),
        startTime: data.range.startTime,
        endTime: data.range.endTime,
        ...data.keyPayload,
      },
      work: data.work,
    });
  };

/*
 * The range: the last 7 days by default, never inverted, and no longer than
 * the application keeps - PRODUCT_ANALYTICS_MAX_RANGE_DAYS, or the days of
 * its retention when it keeps longer (getProductAnalyticsMaxRangeDays, issue
 * #6626) - which also bounds what one read scans. The 7 days are 7 x 24
 * hours before the end, whatever zone the server runs in: in the server's
 * calendar they would be an hour short or long across a clock change (issue
 * #7623). Every other read here that defaults to the last 7 days counts them
 * the same way.
 */
type ReadProductAnalyticsRangeFunction = (
  body: JSONObject,
  application?: RumApplication | undefined,
) => {
  startTime: Date;
  endTime: Date;
};

const readProductAnalyticsRange: ReadProductAnalyticsRangeFunction = (
  body: JSONObject,
  application?: RumApplication | undefined,
): { startTime: Date; endTime: Date } => {
  const endTime: Date =
    readOptionalDateFromBody(body, "endTime") || OneUptimeDate.getCurrentDate();
  const startTime: Date =
    readOptionalDateFromBody(body, "startTime") ||
    OneUptimeDate.addRemoveDurationInDays(endTime, -7);

  if (startTime.getTime() > endTime.getTime()) {
    throw new BadDataException("startTime must not be after endTime");
  }

  const maxRangeDays: number = getProductAnalyticsMaxRangeDays(
    readProductAnalyticsRetentionMonths(application),
  );

  if (
    endTime.getTime() - startTime.getTime() >
    maxRangeDays * 24 * 60 * 60 * 1000
  ) {
    throw new BadDataException(
      `A range can cover at most ${maxRangeDays} days.`,
    );
  }

  return { startTime: startTime, endTime: endTime };
};

/* How many months the application keeps its product analytics (issue #6626). */
type ReadProductAnalyticsRetentionMonthsFunction = (
  application: RumApplication | undefined,
) => number;

const readProductAnalyticsRetentionMonths: ReadProductAnalyticsRetentionMonthsFunction =
  (application: RumApplication | undefined): number => {
    return getProductAnalyticsRetentionMonths(
      application?.productAnalyticsRetentionInMonths,
    );
  };

/* One of the windows the page offers; anything else is refused. */
type ReadDormantAfterDaysFunction = (body: JSONObject) => number;

const readDormantAfterDays: ReadDormantAfterDaysFunction = (
  body: JSONObject,
): number => {
  const value: unknown = body["dormantAfterDays"];

  if (value === undefined || value === null) {
    return DEFAULT_PRODUCT_ANALYTICS_DORMANT_AFTER_DAYS;
  }

  if (
    typeof value !== "number" ||
    !PRODUCT_ANALYTICS_DORMANT_AFTER_DAYS_OPTIONS.includes(value)
  ) {
    throw new BadDataException(
      `dormantAfterDays must be one of ${PRODUCT_ANALYTICS_DORMANT_AFTER_DAYS_OPTIONS.join(", ")}.`,
    );
  }

  return value;
};

/* Rows to skip: a whole number, and not so deep that each page sorts the world. */
type ReadOffsetFromBodyFunction = (body: JSONObject) => number;

const readOffsetFromBody: ReadOffsetFromBodyFunction = (
  body: JSONObject,
): number => {
  const value: unknown = body["offset"];

  if (value === undefined || value === null) {
    return 0;
  }

  if (
    typeof value !== "number" ||
    !Number.isInteger(value) ||
    value < 0 ||
    value > MAX_PRODUCT_ANALYTICS_OFFSET
  ) {
    throw new BadDataException(
      `offset must be a whole number between 0 and ${MAX_PRODUCT_ANALYTICS_OFFSET}`,
    );
  }

  return value;
};

/* The headline numbers: this range and the one before, and the history's totals. */
router.post(
  "/telemetry/rum/product-analytics/summary",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);
      const dormantAfterDays: number = readDormantAfterDays(request.body);

      const summary: JSONObject = await keepProductAnalyticsRead({
        read: "summary",
        request: request,
        range: range,
        keyPayload: { dormantAfterDays: dormantAfterDays },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsSummaryDto =
            await RumProductAnalyticsReadService.getSummary({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              dormantAfterDays: dormantAfterDays,
              now: OneUptimeDate.getCurrentDate(),
            });

          return read as unknown as JSONObject;
        },
      });

      /* The application's setting as it is now, never a kept one. */
      return Response.sendJsonObjectResponse(req, res, {
        ...summary,
        retentionMonths: readProductAnalyticsRetentionMonths(
          request.application,
        ),
      } as unknown as JSONObject);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* Day by day, in the reader's time zone. */
router.post(
  "/telemetry/rum/product-analytics/trend",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const rawTimeZone: unknown = request.body["timeZone"];
      const timeZone: string | null =
        rawTimeZone === undefined || rawTimeZone === null
          ? DEFAULT_PRODUCT_ANALYTICS_TIME_ZONE
          : toProductAnalyticsTimeZone(rawTimeZone);

      if (!timeZone) {
        throw new BadDataException(
          "timeZone must be an IANA time zone, such as Europe/Berlin.",
        );
      }

      const trend: JSONObject = await keepProductAnalyticsRead({
        read: "trend",
        request: request,
        range: range,
        keyPayload: { timeZone: timeZone },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsTrendDto =
            await RumProductAnalyticsReadService.getTrend({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              timeZone: timeZone,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, trend);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* Users and sessions by device, browser, operating system, country, version or page. */
router.post(
  "/telemetry/rum/product-analytics/breakdown",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const dimension: unknown = request.body["dimension"];

      if (
        !PRODUCT_ANALYTICS_DIMENSIONS.includes(
          dimension as ProductAnalyticsDimension,
        )
      ) {
        throw new BadDataException(
          `dimension must be one of ${PRODUCT_ANALYTICS_DIMENSIONS.join(", ")}.`,
        );
      }

      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const breakdown: JSONObject = await keepProductAnalyticsRead({
        read: "breakdown",
        request: request,
        range: range,
        keyPayload: { dimension: dimension },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsBreakdownDto =
            await RumProductAnalyticsReadService.getBreakdown({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              dimension: dimension as ProductAnalyticsDimension,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, breakdown);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * People, one row each. A search reads who signed-in users are, so it is
 * refused - not quietly ignored - for a caller who may not see that: an
 * unfiltered list under a name they typed would be a wrong answer.
 */
router.post(
  "/telemetry/rum/product-analytics/people",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const rawFilter: unknown = request.body["filter"];
      const filter: ProductAnalyticsPeopleFilter =
        rawFilter === undefined || rawFilter === null
          ? ProductAnalyticsPeopleFilter.Active
          : (rawFilter as ProductAnalyticsPeopleFilter);

      if (!PRODUCT_ANALYTICS_PEOPLE_FILTERS.includes(filter)) {
        throw new BadDataException(
          `filter must be one of ${PRODUCT_ANALYTICS_PEOPLE_FILTERS.join(", ")}.`,
        );
      }

      const rawSearch: unknown = request.body["search"];

      if (
        rawSearch !== undefined &&
        rawSearch !== null &&
        (typeof rawSearch !== "string" ||
          rawSearch.length > PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH)
      ) {
        throw new BadDataException(
          `search must be text of at most ${PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH} characters.`,
        );
      }

      const search: string =
        typeof rawSearch === "string" ? rawSearch.trim() : "";

      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);
      const dormantAfterDays: number = readDormantAfterDays(request.body);
      const limit: number = readLimitFromBody(
        request.body,
        DEFAULT_PRODUCT_ANALYTICS_PEOPLE_LIMIT,
        MAX_PRODUCT_ANALYTICS_PEOPLE_LIMIT,
      );
      const offset: number = readOffsetFromBody(request.body);

      /*
       * Decided against the application the access check loaded, as on
       * /list, and enforced by not naming the label in the statements.
       */
      const includeLabel: boolean = await canReadIdentifiedUserLabel({
        databaseProps: request.databaseProps,
        application: request.application,
      });

      if (search && !includeLabel) {
        throw new BadDataException(
          `Your role cannot see who signed-in users are, so it cannot search them by name. ${ASK_FOR_SESSION_REPLAY_IDENTITY}`,
        );
      }

      const people: ProductAnalyticsPeopleDto =
        await RumProductAnalyticsReadService.listPeople({
          projectId: request.projectId,
          rumApplicationId: request.rumApplicationId,
          startTime: range.startTime,
          endTime: range.endTime,
          filter: filter,
          dormantAfterDays: dormantAfterDays,
          now: OneUptimeDate.getCurrentDate(),
          limit: limit,
          offset: offset,
          includeLabel: includeLabel,
          search: search || undefined,
        });

      return Response.sendJsonObjectResponse(req, res, {
        ...people,
        retentionMonths: readProductAnalyticsRetentionMonths(
          request.application,
        ),
      } as unknown as JSONObject);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* One person: what the history knows of them and their sessions, newest first. */
router.post(
  "/telemetry/rum/product-analytics/person",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const personKey: unknown = request.body["personKey"];

      if (!isProductAnalyticsPersonKey(personKey)) {
        throw new BadDataException(
          "personKey must be u: and a 64-character user key, or v: and a 32-character visitor id.",
        );
      }

      const limit: number = readLimitFromBody(
        request.body,
        DEFAULT_PRODUCT_ANALYTICS_PERSON_SESSIONS_LIMIT,
        MAX_PRODUCT_ANALYTICS_PERSON_SESSIONS_LIMIT,
      );
      const offset: number = readOffsetFromBody(request.body);

      const includeLabel: boolean = await canReadIdentifiedUserLabel({
        databaseProps: request.databaseProps,
        application: request.application,
      });

      const person: ProductAnalyticsPersonDetailDto =
        await RumProductAnalyticsReadService.getPerson({
          projectId: request.projectId,
          rumApplicationId: request.rumApplicationId,
          personKey: personKey,
          now: OneUptimeDate.getCurrentDate(),
          limit: limit,
          offset: offset,
          includeLabel: includeLabel,
        });

      return Response.sendJsonObjectResponse(req, res, {
        ...person,
        retentionMonths: readProductAnalyticsRetentionMonths(
          request.application,
        ),
      } as unknown as JSONObject);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * ---- Product analytics events (issue #6444, part two) ----
 *
 * Six reads behind a RUM application's Events, Funnels and Retention pages,
 * over the events the recorders send from every session
 * (RumProductAnalyticsEventReadService). The same door as the five reads
 * above: /list's guard, plan gate and label-scoped application check. They
 * never name who a signed-in user is - a person is counted, not named - so
 * no identity permission is asked for; the user properties they break down
 * by are the identify() traits the application's admins chose to keep for
 * analytics (RumApplication.productAnalyticsUserPropertyKeys).
 *
 * Every value the body carries is checked here, so a bad one is a 400 and
 * never a driver error.
 */

/* An event the body names under `key`: a kind, and a name for a page or a custom event. */
type ReadEventRefFromBodyFunction = (
  body: JSONObject,
  key: string,
) => ProductAnalyticsEventRef;

const readEventRefFromBody: ReadEventRefFromBodyFunction = (
  body: JSONObject,
  key: string,
): ProductAnalyticsEventRef => {
  const event: ProductAnalyticsEventRef | null = toProductAnalyticsEventRef(
    body[key],
  );

  if (!event) {
    throw new BadDataException(
      `${key} must be an event: a kind (${PRODUCT_ANALYTICS_EVENT_KINDS.join(", ")}) and, for a page or a custom event, its name.`,
    );
  }

  return event;
};

/* The segment: at most PRODUCT_ANALYTICS_MAX_SEGMENT_FILTERS field = value filters. */
type ReadSegmentFiltersFromBodyFunction = (
  body: JSONObject,
) => Array<ProductAnalyticsSegmentFilter>;

const readSegmentFiltersFromBody: ReadSegmentFiltersFromBodyFunction = (
  body: JSONObject,
): Array<ProductAnalyticsSegmentFilter> => {
  const value: unknown = body["filters"];

  if (value === undefined || value === null) {
    return [];
  }

  if (
    !Array.isArray(value) ||
    value.length > PRODUCT_ANALYTICS_MAX_SEGMENT_FILTERS
  ) {
    throw new BadDataException(
      `filters must be a list of at most ${PRODUCT_ANALYTICS_MAX_SEGMENT_FILTERS} filters.`,
    );
  }

  return (value as Array<unknown>).map(
    (entry: unknown): ProductAnalyticsSegmentFilter => {
      const filter: ProductAnalyticsSegmentFilter | null =
        toProductAnalyticsSegmentFilter(entry);

      if (!filter) {
        throw new BadDataException(
          "Each filter needs a field, a key for a property or a user property, and a value.",
        );
      }

      return filter;
    },
  );
};

/* The reader's IANA time zone; UTC when the body names none. */
type ReadTimeZoneFromBodyFunction = (body: JSONObject) => string;

const readTimeZoneFromBody: ReadTimeZoneFromBodyFunction = (
  body: JSONObject,
): string => {
  const rawTimeZone: unknown = body["timeZone"];
  const timeZone: string | null =
    rawTimeZone === undefined || rawTimeZone === null
      ? DEFAULT_PRODUCT_ANALYTICS_TIME_ZONE
      : toProductAnalyticsTimeZone(rawTimeZone);

  if (!timeZone) {
    throw new BadDataException(
      "timeZone must be an IANA time zone, such as Europe/Berlin.",
    );
  }

  return timeZone;
};

/* The events the application sent in the range, the most frequent first. */
router.post(
  "/telemetry/rum/product-analytics/event-names",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const rawKind: unknown = request.body["kind"];

      if (
        rawKind !== undefined &&
        rawKind !== null &&
        !PRODUCT_ANALYTICS_EVENT_KINDS.includes(
          rawKind as ProductAnalyticsEventKind,
        )
      ) {
        throw new BadDataException(
          `kind must be one of ${PRODUCT_ANALYTICS_EVENT_KINDS.join(", ")}.`,
        );
      }

      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);
      const kind: ProductAnalyticsEventKind | undefined =
        rawKind === undefined || rawKind === null
          ? undefined
          : (rawKind as ProductAnalyticsEventKind);

      const names: JSONObject = await keepProductAnalyticsRead({
        read: "event-names",
        request: request,
        range: range,
        keyPayload: { kind: kind || null },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsEventNamesDto =
            await RumProductAnalyticsEventReadService.listEventNames({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              kind: kind,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, names);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* One event day by day in the reader's zone, in a segment. */
router.post(
  "/telemetry/rum/product-analytics/event-trend",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const event: ProductAnalyticsEventRef = readEventRefFromBody(
        request.body,
        "event",
      );
      const filters: Array<ProductAnalyticsSegmentFilter> =
        readSegmentFiltersFromBody(request.body);
      const timeZone: string = readTimeZoneFromBody(request.body);
      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const trend: JSONObject = await keepProductAnalyticsRead({
        read: "event-trend",
        request: request,
        range: range,
        keyPayload: { event: event, filters: filters, timeZone: timeZone },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsEventTrendDto =
            await RumProductAnalyticsEventReadService.getEventTrend({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              event: event,
              filters: filters,
              timeZone: timeZone,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, trend);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* One event by a field: device, browser, system, country, version, page or a property. */
router.post(
  "/telemetry/rum/product-analytics/event-breakdown",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const event: ProductAnalyticsEventRef = readEventRefFromBody(
        request.body,
        "event",
      );
      const breakdown: ProductAnalyticsFieldRef | null =
        toProductAnalyticsFieldRef(request.body["breakdown"]);

      if (!breakdown) {
        throw new BadDataException(
          "breakdown must name a field, and a key for a property or a user property.",
        );
      }

      const filters: Array<ProductAnalyticsSegmentFilter> =
        readSegmentFiltersFromBody(request.body);
      const limit: number = readLimitFromBody(
        request.body,
        PRODUCT_ANALYTICS_BREAKDOWN_LIMIT,
        PRODUCT_ANALYTICS_BREAKDOWN_LIMIT,
      );
      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const result: JSONObject = await keepProductAnalyticsRead({
        read: "event-breakdown",
        request: request,
        range: range,
        keyPayload: {
          event: event,
          filters: filters,
          breakdown: breakdown,
          limit: limit,
        },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsEventBreakdownDto =
            await RumProductAnalyticsEventReadService.getEventBreakdown({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              event: event,
              filters: filters,
              breakdown: breakdown,
              limit: limit,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, result);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* The property and user property keys one event carried: what to break it down by. */
router.post(
  "/telemetry/rum/product-analytics/event-properties",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const event: ProductAnalyticsEventRef = readEventRefFromBody(
        request.body,
        "event",
      );
      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const properties: JSONObject = await keepProductAnalyticsRead({
        read: "event-properties",
        request: request,
        range: range,
        keyPayload: { event: event },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsEventPropertiesDto =
            await RumProductAnalyticsEventReadService.getEventProperties({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              event: event,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, properties);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* A funnel of two to six steps, in a window the page offers, in a segment. */
router.post(
  "/telemetry/rum/product-analytics/funnel",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const rawSteps: unknown = request.body["steps"];

      if (
        !Array.isArray(rawSteps) ||
        rawSteps.length < PRODUCT_ANALYTICS_FUNNEL_MIN_STEPS ||
        rawSteps.length > PRODUCT_ANALYTICS_FUNNEL_MAX_STEPS
      ) {
        throw new BadDataException(
          `steps must be a list of ${PRODUCT_ANALYTICS_FUNNEL_MIN_STEPS} to ${PRODUCT_ANALYTICS_FUNNEL_MAX_STEPS} events.`,
        );
      }

      const steps: Array<ProductAnalyticsEventRef> = (
        rawSteps as Array<unknown>
      ).map((step: unknown, index: number): ProductAnalyticsEventRef => {
        const event: ProductAnalyticsEventRef | null =
          toProductAnalyticsEventRef(step);

        if (!event) {
          throw new BadDataException(
            `Step ${index + 1} must be an event: a kind (${PRODUCT_ANALYTICS_EVENT_KINDS.join(", ")}) and, for a page or a custom event, its name.`,
          );
        }

        return event;
      });

      const rawWindow: unknown = request.body["windowMs"];
      const windowMs: number =
        rawWindow === undefined || rawWindow === null
          ? DEFAULT_PRODUCT_ANALYTICS_FUNNEL_WINDOW_MS
          : (rawWindow as number);

      if (
        typeof windowMs !== "number" ||
        !PRODUCT_ANALYTICS_FUNNEL_WINDOWS_MS.includes(windowMs)
      ) {
        throw new BadDataException(
          `windowMs must be one of ${PRODUCT_ANALYTICS_FUNNEL_WINDOWS_MS.join(", ")}.`,
        );
      }

      const filters: Array<ProductAnalyticsSegmentFilter> =
        readSegmentFiltersFromBody(request.body);
      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const funnel: JSONObject = await keepProductAnalyticsRead({
        read: "funnel",
        request: request,
        range: range,
        keyPayload: { steps: steps, filters: filters, windowMs: windowMs },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsFunnelDto =
            await RumProductAnalyticsEventReadService.getFunnel({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              steps: steps,
              filters: filters,
              windowMs: windowMs,
              now: OneUptimeDate.getCurrentDate(),
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, funnel);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/* Retention: cohorts by the first start event, returning on the return event. */
router.post(
  "/telemetry/rum/product-analytics/retention",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const request: ProductAnalyticsRequest =
        await readProductAnalyticsRequest(req);

      const startEvent: ProductAnalyticsEventRef = readEventRefFromBody(
        request.body,
        "startEvent",
      );
      const returnEvent: ProductAnalyticsEventRef = readEventRefFromBody(
        request.body,
        "returnEvent",
      );

      const rawPeriod: unknown = request.body["period"];
      const period: ProductAnalyticsRetentionPeriod =
        rawPeriod === undefined || rawPeriod === null
          ? ProductAnalyticsRetentionPeriod.Week
          : (rawPeriod as ProductAnalyticsRetentionPeriod);

      if (!PRODUCT_ANALYTICS_RETENTION_PERIODS.includes(period)) {
        throw new BadDataException(
          `period must be one of ${PRODUCT_ANALYTICS_RETENTION_PERIODS.join(", ")}.`,
        );
      }

      const filters: Array<ProductAnalyticsSegmentFilter> =
        readSegmentFiltersFromBody(request.body);
      const timeZone: string = readTimeZoneFromBody(request.body);
      const range: { startTime: Date; endTime: Date } =
        readProductAnalyticsRange(request.body, request.application);

      const retention: JSONObject = await keepProductAnalyticsRead({
        read: "retention",
        request: request,
        range: range,
        keyPayload: {
          startEvent: startEvent,
          returnEvent: returnEvent,
          filters: filters,
          period: period,
          timeZone: timeZone,
        },
        work: async (): Promise<JSONObject> => {
          const read: ProductAnalyticsRetentionDto =
            await RumProductAnalyticsEventReadService.getRetention({
              projectId: request.projectId,
              rumApplicationId: request.rumApplicationId,
              startTime: range.startTime,
              endTime: range.endTime,
              startEvent: startEvent,
              returnEvent: returnEvent,
              filters: filters,
              period: period,
              timeZone: timeZone,
            });

          return read as unknown as JSONObject;
        },
      });

      return Response.sendJsonObjectResponse(req, res, retention);
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * Who a User Flows read is narrowed to, from the body's `filters`, spelled as
 * /list spells them. One at a time: the page shows one person or one session.
 *
 * Every filter /list allows is allowed here, and the reference has the same
 * gate. What differs is the answer to a filter that cannot be applied. /list
 * drops it and says so, because the rest of the list is worth reading. Here
 * the filter IS the question, so it is a 400 instead - for a caller the
 * identity permission denies as well, who would otherwise be shown everyone's
 * journeys under one person's name. Not a 403: the Dashboard takes that for
 * "no access to this page" and leaves it.
 */
type ReadUserFlowScopeFunction = (data: {
  filters: JSONObject;
  projectId: ObjectID;
  canReadIdentity: boolean;
}) => UserFlowJourneysScope | undefined;

const USER_FLOW_SCOPE_FILTERS: Array<string> = [
  "identifiedUserRef",
  "identifiedUserKey",
  "visitorId",
  "sessionId",
];

const getUserFlowScopeFilters: (filters: JSONObject) => Array<string> = (
  filters: JSONObject,
): Array<string> => {
  return USER_FLOW_SCOPE_FILTERS.filter((key: string): boolean => {
    return filters[key] !== undefined && filters[key] !== null;
  });
};

const readUserFlowScope: ReadUserFlowScopeFunction = (data: {
  filters: JSONObject;
  projectId: ObjectID;
  canReadIdentity: boolean;
}): UserFlowJourneysScope | undefined => {
  const named: Array<string> = getUserFlowScopeFilters(data.filters);

  if (named.length === 0) {
    return undefined;
  }

  if (named.length > 1) {
    throw new BadDataException(
      `Narrow a user flow by one of ${USER_FLOW_SCOPE_FILTERS.join(", ")} at a time.`,
    );
  }

  const value: unknown = data.filters[named[0] as string];

  switch (named[0]) {
    case "identifiedUserRef":
      if (!SessionReplayIdentity.isUsableUserRef(value)) {
        throw new BadDataException(
          `identifiedUserRef must be a non-empty string of at most ${SESSION_REPLAY_MAX_USER_REF_LENGTH} characters.`,
        );
      }

      if (!data.canReadIdentity) {
        throw new BadDataException(
          `Your role cannot read end-user identity, so it cannot look a user up by their reference. Pick them from the list of users instead. ${ASK_FOR_SESSION_REPLAY_IDENTITY}`,
        );
      }

      // Every key the reference has, as the session list's user filter (#13027).
      return {
        kind: "user",
        identifiedUserKeys: SessionReplayIdentity.buildUserKeys({
          projectId: data.projectId,
          userRef: value,
        }),
      };
    case "identifiedUserKey":
      if (!SessionReplayIdentity.isUserKey(value)) {
        throw new BadDataException(
          "identifiedUserKey must be a 64-character lowercase hex key.",
        );
      }

      return { kind: "user", identifiedUserKeys: [value] };
    case "visitorId":
      if (!SessionIdentity.isVisitorId(value)) {
        throw new BadDataException(
          "visitorId must be a 32-character lowercase hex visitor id.",
        );
      }

      return { kind: "visitor", visitorId: value };
    default:
      return {
        kind: "session",
        sessionId: readSessionIdFromBody(data.filters),
      };
  }
};

/*
 * User Flows: the ordered page journey of each recorded session in the
 * window, for the flow map, paths and drop-off views (see
 * SessionReplayUserFlowReadService for where the order comes from).
 *
 * Same guard, plan gate and label-scoped application check as /users: it
 * projects only manifest-level columns the session list already shows -
 * pages, device facts and signal counts - never a payload. A read over
 * everyone names no identity column at all; one narrowed to a person or a
 * session says who that is, deciding the label as /list does.
 */
router.post(
  "/telemetry/rum/session-replay/user-flow",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const rumApplicationId: ObjectID = readObjectIdFromBody(
        body,
        "rumApplicationId",
      );

      const application: RumApplication =
        await assertSessionReplayApplicationAccess({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          databaseProps: databaseProps,
          permissions: SESSION_REPLAY_LIST_PERMISSIONS,
        });

      const startTime: Date =
        readOptionalDateFromBody(body, "startTime") ||
        OneUptimeDate.addRemoveDurationInDays(
          OneUptimeDate.getCurrentDate(),
          -7,
        );

      const endTime: Date =
        readOptionalDateFromBody(body, "endTime") ||
        OneUptimeDate.getCurrentDate();

      if (startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must not be after endTime"),
        );
      }

      const filters: JSONObject = (body["filters"] as JSONObject) || {};

      /*
       * Decided against the application the access check loaded, as on /list,
       * and only when the read names a person or a session at all: a read
       * over everyone has no use for the answer.
       */
      const canReadIdentity: boolean =
        getUserFlowScopeFilters(filters).length > 0 &&
        (await canReadIdentifiedUserLabel({
          databaseProps: databaseProps,
          application: application,
        }));

      const scope: UserFlowJourneysScope | undefined = readUserFlowScope({
        filters: filters,
        projectId: projectId,
        canReadIdentity: canReadIdentity,
      });

      /* `limit` caps the SESSIONS read, newest first. */
      const maxSessions: number = readLimitFromBody(
        body,
        USER_FLOW_DEFAULT_MAX_SESSIONS,
        USER_FLOW_MAX_SESSIONS,
      );

      const result: UserFlowJourneysResponseDto =
        await SessionReplayUserFlowReadService.readJourneys({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
          startTime: startTime,
          endTime: endTime,
          maxSessions: maxSessions,
          scope: scope,
          includeIdentifiedUserLabel: canReadIdentity,
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        result as unknown as JSONObject,
      );
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Manifest Endpoint ---

router.post(
  "/telemetry/rum/session-replay/manifest",
  ...requireSessionReplayPayloadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;
      const sessionId: string = readSessionIdFromBody(body);

      /*
       * Optional disambiguator, validated but NOT trusted: the header it
       * selects still names the application that gets authorized.
       */
      const requestedApplicationId: ObjectID | undefined =
        readOptionalObjectIdFromBody(body, "rumApplicationId");

      const authorized: AuthorizedSession = await resolveAuthorizedSession({
        projectId: projectId,
        sessionId: sessionId,
        databaseProps: databaseProps,
        rumApplicationId: requestedApplicationId,
      });

      const header: SessionReplaySessionHeader = authorized.header;

      /*
       * The authorized application, resolved server-side from the header.
       * Every chunk-table read below is pinned to it: that table's replace
       * key is (projectId, sessionId, tabId, chunkIndex) with
       * rumApplicationId a plain column, so (projectId, sessionId) alone
       * is not enough to keep two applications' recordings apart.
       */
      const authorizedApplicationId: ObjectID = new ObjectID(
        header.rumApplicationId,
      );

      /*
       * A live-session poll reuses the view row the first read created.
       *
       * The player re-fetches the manifest every 30s while a session is
       * still recording, and each of those is the same person continuing
       * the same viewing, not a new disclosure. Writing a row per poll
       * would turn one viewing into dozens of audit entries and bury the
       * signal the audit exists for. The row is reused ONLY when the
       * caller proves it is theirs (looked up by viewedByUserId) AND it
       * is for this session; anything else - somebody else's viewId, a
       * different session, an id that no longer exists - is a fresh
       * recordView, exactly as if isRefresh had not been sent.
       */
      let viewId: string | null = null;

      const isRefresh: boolean = body["isRefresh"] === true;
      const refreshViewId: ObjectID | undefined = isRefresh
        ? readOptionalObjectIdFromBody(body, "viewId")
        : undefined;

      if (refreshViewId && databaseProps.userId) {
        const ownView: RumSessionReplayView | null =
          await RumSessionReplayViewService.findOwnView({
            viewId: refreshViewId,
            projectId: projectId,
            viewedByUserId: databaseProps.userId,
            sessionId: sessionId,
          });

        if (
          ownView &&
          ownView.id &&
          ownView.rumApplicationId &&
          ownView.rumApplicationId.toString() ===
            authorizedApplicationId.toString()
        ) {
          viewId = ownView.id.toString();
        }
      }

      if (viewId === null) {
        /*
         * The audit row is written BEFORE the manifest is built, not
         * after. A read that fails halfway through still happened, and
         * an audit that only records successful reads is an audit an
         * attacker can evade by aborting the request.
         *
         * linkedIncidentId is validated rather than constructed blindly:
         * ObjectID's constructor checks nothing, and a malformed id would
         * fail the audit insert - and with it the playback it audits. A
         * bad link is dropped; the view is still recorded.
         */
        const rawLinkedIncidentId: unknown = body["linkedIncidentId"];

        const view: RumSessionReplayView =
          await RumSessionReplayViewService.recordView({
            projectId: projectId,
            rumApplicationId: authorizedApplicationId,
            sessionId: sessionId,
            viewedByUserId: databaseProps.userId,
            ipAddress: getClientIp(req),
            userAgent:
              typeof req.headers["user-agent"] === "string"
                ? req.headers["user-agent"]
                : undefined,
            accessReason:
              typeof body["accessReason"] === "string"
                ? (body["accessReason"] as string)
                : undefined,
            linkedIncidentId:
              typeof rawLinkedIncidentId === "string" &&
              ObjectID.isValidUUID(rawLinkedIncidentId)
                ? new ObjectID(rawLinkedIncidentId)
                : undefined,
            linkedExceptionFingerprint:
              typeof body["linkedExceptionFingerprint"] === "string" &&
              body["linkedExceptionFingerprint"].length > 0
                ? (body["linkedExceptionFingerprint"] as string)
                : undefined,
          });

        viewId = view.id ? view.id.toString() : null;
      }

      const manifest: SessionReplayManifest =
        await SessionReplayReadService.getManifest({
          header: header,
          projectId: projectId,
          rumApplicationId: authorizedApplicationId,
          sessionId: sessionId,
        });

      /*
       * The identity columns are read by a SEPARATE statement that runs
       * only after the narrower identity check passes for the application
       * the caller was just authorized against. Nothing above named them,
       * so a caller without the permission never causes a statement that
       * touches identifiedUserLabel or identifiedUserTraits to exist.
       *
       * It reads at the header's start, the newest version's, which is
       * the row its answer comes from (see getSessionIdentity).
       */
      let identity: SessionReplaySessionIdentity | null = null;

      if (
        await canReadIdentifiedUserLabel({
          databaseProps: databaseProps,
          application: authorized.application,
        })
      ) {
        identity = await SessionReplayReadService.getSessionIdentity({
          projectId: projectId,
          rumApplicationId: authorizedApplicationId,
          sessionId: sessionId,
          startTime: header.startTime,
        });
      }

      const responseHeader: SessionReplaySessionHeader = identity
        ? {
            ...manifest.header,
            identifiedUserLabel: identity.identifiedUserLabel,
            identifiedUserTraits: identity.identifiedUserTraits,
          }
        : manifest.header;

      return Response.sendJsonObjectResponse(req, res, {
        /*
         * viewId is echoed back so the player's heartbeat can advance the
         * very row this read created (or reused), instead of guessing at
         * one.
         */
        viewId: viewId,
        header: responseHeader as unknown as JSONObject,
        tabs: manifest.tabs as unknown as JSONObject,
        isChunkIndexTruncated: manifest.isChunkIndexTruncated,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Chunk Endpoint ---

/*
 * Chunk pages are gzipped here, in the route, rather than by nginx or a
 * middleware. The `payload` column holds DECOMPRESSED rrweb JSON (the
 * recorder's gzip is undone at ingest so the read cap can be judged on
 * real bytes), so a page is 1-8 MB of highly repetitive text on the wire
 * unless something compresses it again. Nginx cannot: the body is
 * application/octet-stream, which is deliberately outside its gzip_types
 * (Nginx/default.conf.template), and adding it there would also
 * re-compress pprof downloads that are already gzip. Nothing else in the
 * API adds response compression.
 *
 * Async zlib runs on the libuv threadpool, so the API event loop is never
 * blocked by a page. Measured on a development machine: level 4 shrinks a
 * realistic 8.4 MB page 8.7x in ~130 ms of threadpool time, which is why
 * level 4 rather than the default 6 - the extra levels cost CPU for a few
 * percent of size on JSON that already compresses this well.
 */
const gzipAsync: (input: Buffer, options: zlib.ZlibOptions) => Promise<Buffer> =
  promisify(zlib.gzip);

/* Mirrors nginx's gzip_min_length: a page this small gains nothing. */
const SESSION_REPLAY_GZIP_MIN_BYTES: number = 1024;
const SESSION_REPLAY_GZIP_LEVEL: number = 4;

type AcceptsGzipEncodingFunction = (req: ExpressRequest) => boolean;

/*
 * Reads Accept-Encoding by hand instead of via req.acceptsEncodings so
 * the route depends only on the headers object (which is all a plain
 * request object is guaranteed to carry). Tolerates a repeated header
 * (array), q-values, and the x-gzip alias; "gzip;q=0" is an explicit
 * refusal and wins over any other gzip token.
 */
const acceptsGzipEncoding: AcceptsGzipEncodingFunction = (
  req: ExpressRequest,
): boolean => {
  const raw: unknown = req.headers?.["accept-encoding"];

  let headerValue: string;

  if (Array.isArray(raw)) {
    headerValue = raw.join(",");
  } else if (typeof raw === "string") {
    headerValue = raw;
  } else {
    return false;
  }

  let gzipAccepted: boolean = false;

  for (const token of headerValue.toLowerCase().split(",")) {
    const parts: Array<string> = token.split(";");
    const coding: string = (parts[0] ?? "").trim();

    if (coding !== "gzip" && coding !== "x-gzip") {
      continue;
    }

    let quality: number = 1;

    for (const parameter of parts.slice(1)) {
      const [name, value] = parameter.split("=");

      if ((name ?? "").trim() === "q") {
        quality = Number.parseFloat((value ?? "").trim());
      }
    }

    if (Number.isNaN(quality) || quality <= 0) {
      return false;
    }

    gzipAccepted = true;
  }

  return gzipAccepted;
};

router.post(
  "/telemetry/rum/session-replay/chunks",
  ...requireSessionReplayPayloadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;
      const sessionId: string = readSessionIdFromBody(body);

      const tabId: unknown = body["tabId"];

      if (typeof tabId !== "string" || tabId.length === 0) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("tabId is required"),
        );
      }

      const rawChunkIndexes: unknown = body["chunkIndexes"];

      if (!Array.isArray(rawChunkIndexes) || rawChunkIndexes.length === 0) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("chunkIndexes is required"),
        );
      }

      const chunkIndexes: Array<number> = rawChunkIndexes.filter(
        (index: unknown): index is number => {
          return (
            typeof index === "number" && Number.isInteger(index) && index >= 0
          );
        },
      );

      if (chunkIndexes.length !== rawChunkIndexes.length) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "chunkIndexes must contain only non-negative integers",
          ),
        );
      }

      /*
       * Checked here as well as inside the read service: the route should
       * refuse an abusive request before it authorizes and queries
       * anything, and the service must refuse it for any future caller
       * that does not come through this route.
       */
      if (chunkIndexes.length > MAX_SESSION_REPLAY_CHUNKS_PER_READ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `A maximum of ${MAX_SESSION_REPLAY_CHUNKS_PER_READ} chunks may be requested at a time.`,
          ),
        );
      }

      /*
       * Served from the 30s authorization cache: a session is 60 chunk
       * pages at most, and re-aggregating its header plus re-loading the
       * application's labels for every one of them is what made seeks
       * stutter. The label decision itself is still made against the
       * caller's current permissions on every request.
       */
      const authorized: AuthorizedSession = await resolveAuthorizedSession({
        projectId: projectId,
        sessionId: sessionId,
        databaseProps: databaseProps,
        rumApplicationId: readOptionalObjectIdFromBody(
          body,
          "rumApplicationId",
        ),
        allowCached: true,
      });

      const header: SessionReplaySessionHeader = authorized.header;

      const read: SessionReplayChunkReadResult =
        await SessionReplayReadService.getChunks({
          projectId: projectId,
          /* Always the application the caller was authorized against. */
          rumApplicationId: new ObjectID(header.rumApplicationId),
          sessionId: sessionId,
          tabId: tabId,
          chunkIndexes: chunkIndexes,
        });

      /*
       * Concatenated binary frames: [u32 chunkIndex][u32 byteLength][bytes]
       * repeated, little-endian, application/octet-stream.
       *
       * Not JSON: the payload is already a JSON document, so a JSON
       * envelope would force the server to re-escape and the browser to
       * double-parse several megabytes per page. The length prefix lets
       * the player slice the response without scanning it.
       */
      const frames: Array<Buffer> = [];

      /*
       * The byte cap is re-checked here against the bytes actually being
       * framed, not only against what the read service believed. This is
       * the last place the size of the response is knowable, so it is the
       * one place a cap on the response can be absolute regardless of how
       * stored size was estimated upstream. Like the service, it answers
       * with the prefix that fits rather than refusing - and never with
       * nothing: a single chunk is bounded by the ingest cap, and a chunk
       * that could never be served would dead-end playback at it forever.
       */
      let responseBytes: number = 0;
      const omittedChunkIndexes: Array<number> = [...read.omittedChunkIndexes];

      for (const chunk of read.chunks) {
        const payloadBuffer: Buffer = Buffer.from(chunk.payload, "utf8");

        const framedBytes: number = payloadBuffer.length + 8;

        if (
          frames.length > 0 &&
          (responseBytes + framedBytes > MAX_SESSION_REPLAY_READ_BYTES ||
            omittedChunkIndexes.length > 0)
        ) {
          omittedChunkIndexes.push(chunk.chunkIndex);
          continue;
        }

        responseBytes += framedBytes;

        const headerBuffer: Buffer = Buffer.alloc(8);
        headerBuffer.writeUInt32LE(chunk.chunkIndex, 0);
        headerBuffer.writeUInt32LE(payloadBuffer.length, 4);
        frames.push(headerBuffer, payloadBuffer);
      }

      const responseBody: Buffer = Buffer.concat(frames);

      /*
       * The read cap and the omitted list above are judged on the
       * uncompressed frames: they bound what the player must hold in
       * memory, not what crosses the wire. Only the bytes sent change.
       */
      let bodyToSend: Buffer = responseBody;
      let contentEncoding: string | undefined = undefined;

      if (
        responseBody.length >= SESSION_REPLAY_GZIP_MIN_BYTES &&
        acceptsGzipEncoding(req)
      ) {
        bodyToSend = await gzipAsync(responseBody, {
          level: SESSION_REPLAY_GZIP_LEVEL,
        });
        contentEncoding = "gzip";
      }

      res.setHeader("Content-Type", "application/octet-stream");

      /*
       * Set on both branches: the representation depends on the request
       * header even when the answer is identity, and it is identical to
       * what nginx's gzip_vary would emit for a body it compressed itself.
       */
      res.setHeader("Vary", "Accept-Encoding");

      if (contentEncoding) {
        res.setHeader("Content-Encoding", contentEncoding);
      }

      res.setHeader("Content-Length", bodyToSend.length.toString());

      /*
       * Which requested chunks exist but were left out for size, so a
       * client that cares can ask for them in a smaller page instead of
       * reading their absence as a gap in the recording.
       */
      if (omittedChunkIndexes.length > 0) {
        res.setHeader(
          "X-OneUptime-Replay-Omitted-Chunks",
          omittedChunkIndexes
            .sort((a: number, b: number): number => {
              return a - b;
            })
            .join(","),
        );
      }
      /*
       * A recording is personal data. Nothing about it may sit in a
       * shared cache, and the browser should not keep it on disk either.
       */
      res.setHeader("Cache-Control", "no-store");
      res.send(bodyToSend);
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Heartbeat Endpoint ---

router.post(
  "/telemetry/rum/session-replay/heartbeat",
  ...requireSessionReplayPayloadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const viewId: ObjectID = readObjectIdFromBody(body, "viewId");

      const secondsWatched: unknown = body["secondsWatched"];

      if (
        typeof secondsWatched !== "number" ||
        !Number.isFinite(secondsWatched)
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("secondsWatched must be a number"),
        );
      }

      /*
       * SEMANTICS: secondsWatched is the cumulative seconds of footage the
       * player has PLAYED for this view (accumulated client-side while
       * playback runs, scaled by speed), not the furthest offset reached.
       * Floored to the 15s heartbeat cadence and clamped by the service,
       * which is monotonic and writes nothing when the value does not
       * advance, so a chatty client costs at most one UPDATE per 15
       * seconds watched without any server-side timer or cross-pod
       * throttle state.
       */
      const throttledSeconds: number = normalizeSecondsWatched(secondsWatched);

      /*
       * secondsWatched is a privacy control, not telemetry: it is shown on
       * the player as "who watched how much of this recording". Scoping
       * the write to the tenant alone would let any principal holding the
       * payload permission inflate somebody else's audit row for a session
       * they may not even read, which forges the very record the design
       * relies on.
       *
       * The row is therefore looked up as the CALLER'S own view row - a
       * viewId belonging to anyone else matches nothing and is refused
       * indistinguishably from one that does not exist - and the
       * application it points at is authorized exactly as a payload read
       * would be. That ONE lookup also carries the row's current figure,
       * so a heartbeat that does not advance it ends here with no write.
       */
      if (!databaseProps.userId) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthorizedException(
            "You do not have access to this session replay view.",
          ),
        );
      }

      const view: RumSessionReplayView | null =
        await RumSessionReplayViewService.findOwnView({
          viewId: viewId,
          projectId: projectId,
          viewedByUserId: databaseProps.userId,
        });

      if (!view || !view.rumApplicationId) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthorizedException(
            "You do not have access to this session replay view.",
          ),
        );
      }

      await assertSessionReplayApplicationAccess({
        projectId: projectId,
        rumApplicationId: view.rumApplicationId,
        databaseProps: databaseProps,
        permissions: SESSION_REPLAY_PAYLOAD_PERMISSIONS,
        allowCached: true,
      });

      const currentSecondsWatched: number = view.secondsWatched || 0;

      await RumSessionReplayViewService.recordSecondsWatched({
        viewId: viewId,
        projectId: projectId,
        secondsWatched: throttledSeconds,
        currentSecondsWatched: currentSecondsWatched,
      });

      return Response.sendJsonObjectResponse(req, res, {
        secondsWatched: Math.max(currentSecondsWatched, throttledSeconds),
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Views Endpoint ---

/*
 * Who has watched this recording. The audit table has been written on
 * every manifest read since the feature shipped and nothing surfaced it;
 * the player header now can. Payload permission, because the list of
 * viewers is a fact about a recording of a real person and belongs to
 * the people who may watch it. Pinned to the application the session was
 * authorized under: sessionId is only unique within an application.
 */
const MAX_SESSION_REPLAY_VIEWS_LIMIT: number = 50;

router.post(
  "/telemetry/rum/session-replay/views",
  ...requireSessionReplayPayloadAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;
      const sessionId: string = readSessionIdFromBody(body);

      const authorized: AuthorizedSession = await resolveAuthorizedSession({
        projectId: projectId,
        sessionId: sessionId,
        databaseProps: databaseProps,
        rumApplicationId: readOptionalObjectIdFromBody(
          body,
          "rumApplicationId",
        ),
        allowCached: true,
      });

      const views: Array<RumSessionReplayView> =
        await RumSessionReplayViewService.getViewsForSession({
          projectId: projectId,
          rumApplicationId: new ObjectID(authorized.header.rumApplicationId),
          sessionId: sessionId,
          limit: readLimitFromBody(
            body,
            MAX_SESSION_REPLAY_VIEWS_LIMIT,
            MAX_SESSION_REPLAY_VIEWS_LIMIT,
          ),
        });

      return Response.sendJsonObjectResponse(req, res, {
        views: views.map((view: RumSessionReplayView): JSONObject => {
          return {
            id: view.id ? view.id.toString() : null,
            viewedAt: view.viewedAt ? view.viewedAt.toISOString() : null,
            secondsWatched: view.secondsWatched ?? 0,
            accessReason: view.accessReason || "",
            viewedByUserId: view.viewedByUserId
              ? view.viewedByUserId.toString()
              : null,
            viewedByUser: view.viewedByUser
              ? {
                  id: view.viewedByUser.id
                    ? view.viewedByUser.id.toString()
                    : null,
                  name: view.viewedByUser.name
                    ? view.viewedByUser.name.toString()
                    : "",
                  email: view.viewedByUser.email
                    ? view.viewedByUser.email.toString()
                    : "",
                  profilePictureId: view.viewedByUser.profilePictureId
                    ? view.viewedByUser.profilePictureId.toString()
                    : null,
                }
              : null,
          };
        }) as unknown as JSONObject,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay For Exception Endpoint ---

router.post(
  "/telemetry/rum/session-replay/for-exception",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const fingerprint: unknown = body["fingerprint"];

      if (typeof fingerprint !== "string" || fingerprint.length === 0) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("fingerprint is required"),
        );
      }

      const primaryEntityId: ObjectID | undefined =
        readOptionalObjectIdFromBody(body, "primaryEntityId");
      const rawPrimaryEntityType: unknown = body["primaryEntityType"];
      let primaryEntityType: ServiceType | undefined = undefined;

      if (
        rawPrimaryEntityType !== undefined &&
        rawPrimaryEntityType !== null &&
        rawPrimaryEntityType !== ""
      ) {
        if (
          typeof rawPrimaryEntityType !== "string" ||
          !Object.values(ServiceType).includes(
            rawPrimaryEntityType as ServiceType,
          )
        ) {
          throw new BadDataException("primaryEntityType is not valid");
        }

        primaryEntityType = rawPrimaryEntityType as ServiceType;
      }

      if (primaryEntityId === undefined && primaryEntityType !== undefined) {
        throw new BadDataException("primaryEntityId is required with its type");
      }

      /*
       * An exception is not scoped to a RUM application, so there is no
       * single application to authorize against. Restrict the query to
       * the applications the caller's labels reach instead.
       */
      const accessibleApplications: AccessibleRumApplications =
        await resolveAccessibleRumApplicationIds({
          databaseProps: databaseProps,
          permissions: SESSION_REPLAY_LIST_PERMISSIONS,
        });

      let startTime: Date | undefined = readOptionalDateFromBody(
        body,
        "startTime",
      );
      let endTime: Date | undefined = readOptionalDateFromBody(body, "endTime");

      /*
       * The exception page knows WHEN the error happened. A session that
       * contains that moment started at most one maximum session length
       * before it (plus skew padding), so the window is derived from the
       * moment rather than left to the 30-day default - a fraction of
       * the partitions, and the card finds the session of THIS instance
       * rather than the newest session that ever hit the fingerprint.
       */
      const rawErrorTime: unknown = body["errorTimeUnixMs"];

      if (
        startTime === undefined &&
        endTime === undefined &&
        typeof rawErrorTime === "number" &&
        Number.isFinite(rawErrorTime) &&
        rawErrorTime > 0
      ) {
        startTime = new Date(
          rawErrorTime -
            SESSION_REPLAY_MAX_SESSION_MS -
            SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS,
        );
        endTime = new Date(
          rawErrorTime + SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS,
        );
      }

      if (startTime && endTime && startTime.getTime() > endTime.getTime()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("startTime must not be after endTime"),
        );
      }

      /* Pin to the session the caller already knows threw, when it does. */
      const pinnedSessionId: unknown = body["sessionId"];

      /*
       * The exception's occurrences are its own and those of the exceptions
       * merged into it, which count on it: a session that threw one of
       * them threw this exception (TelemetryExceptionService
       * .getGroupFingerprintsOfFingerprint). Only what the data means is
       * read; which sessions the caller may see is the lookup's below.
       */
      const groupFingerprints: Array<string> =
        await TelemetryExceptionService.getGroupFingerprintsOfFingerprint({
          projectId: projectId,
          fingerprint: fingerprint,
          ...(primaryEntityId !== undefined && { primaryEntityId }),
        });

      const sessions: Array<SessionReplayExceptionSession> =
        await SessionReplayReadService.getSessionsForException({
          projectId: projectId,
          exceptionFingerprint: fingerprint,
          mergedExceptionFingerprints: groupFingerprints.filter(
            (groupFingerprint: string): boolean => {
              return groupFingerprint !== fingerprint;
            },
          ),
          ...(primaryEntityId !== undefined && { primaryEntityId }),
          ...(primaryEntityType !== undefined && { primaryEntityType }),
          accessibleRumApplicationIds: accessibleApplications.applicationIds,
          excludedRumApplicationIds:
            accessibleApplications.excludedApplicationIds,
          ...(startTime !== undefined && { startTime }),
          ...(endTime !== undefined && { endTime }),
          ...(typeof pinnedSessionId === "string" &&
            pinnedSessionId.length > 0 && { sessionId: pinnedSessionId }),
          limit: readLimitFromBody(
            body,
            MAX_SESSION_REPLAY_FOR_EXCEPTION_LIMIT,
            MAX_SESSION_REPLAY_FOR_EXCEPTION_LIMIT,
          ),
        });

      return Response.sendJsonObjectResponse(req, res, {
        sessions: sessions as unknown as JSONObject,
        // Never cut short: see /session-replay/resolve.
        isApplicationScopeTruncated: false,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

// --- Session Replay Ingest Status Endpoint ---

/*
 * Recording health for one application: is replay switched on at every
 * level, when did the last chunk actually land, and how much of the byte
 * budgets is spent. This is what lets the Dashboard answer "why are there
 * no recordings?" and "am I about to hit my budget?" as states rather than
 * leaving the customer to infer them from silence — the ingest gate's
 * refusals are deliberately quiet toward end users' browsers, so this
 * endpoint is the loud side of that trade.
 *
 * Reads settings metadata and Redis counters only; never touches recording
 * payloads, so list-level access is the right bar.
 *
 * The application row is loaded with root props even though its columns
 * carry their own read ACLs. That is deliberate and bounded: every column
 * returned here (appIdentifier, the replay policy fields, the two health
 * timestamps) is readable by a plain project Viewer under its declared
 * ACL — the least-privileged read tier there is — while this route demands
 * the STRICTER session-replay list permission and pins tenancy and label
 * scope first. Nothing is disclosed that the caller's project peers cannot
 * already read through the generic CRUD API. If a column with a narrower
 * ACL (e.g. anything identity-adjacent) is ever added to this SELECT, it
 * must get an explicit permission check, not a wider isRoot ride-along.
 */
router.post(
  "/telemetry/rum/session-replay/ingest-status",
  ...requireSessionReplayListAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const rumApplicationId: ObjectID = readObjectIdFromBody(
        body,
        "rumApplicationId",
      );

      await assertSessionReplayApplicationAccess({
        projectId: projectId,
        rumApplicationId: rumApplicationId,
        databaseProps: databaseProps,
        permissions: SESSION_REPLAY_LIST_PERMISSIONS,
      });

      const application: RumApplication | null =
        await RumApplicationService.findOneBy({
          query: {
            _id: rumApplicationId.toString(),
            projectId: projectId,
          },
          select: {
            _id: true,
            appIdentifier: true,
            isSessionReplayEnabled: true,
            sessionReplayAllowedOrigins: true,
            sessionReplaySamplePercentage: true,
            sessionReplayCaptureTrigger: true,
            sessionReplayConsentMode: true,
            sessionReplayMaskingMode: true,
            sessionReplayRetentionInDays: true,
            sessionReplayMonthlyBudgetInGB: true,
            sessionReplayLastChunkReceivedAt: true,
            sessionReplayBudgetExceededAt: true,
            /*
             * Stamped by the /config route on every recorder load (through
             * the throttled updateLastSeen path), so this is "when did the
             * recorder last run on the customer's site" - the fact that
             * separates "never installed" from "installed but uploading
             * nothing".
             */
            lastSeenAt: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (!application) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("RUM application not found."),
        );
      }

      const project: Project | null = await ProjectService.findOneBy({
        query: {
          _id: projectId.toString(),
        },
        select: {
          isSessionReplayAllowed: true,
        },
        props: {
          isRoot: true,
        },
      });

      const appIdentifier: string = String(
        (application as unknown as JSONObject)["appIdentifier"] || "",
      );

      /*
       * Every counter below is independent and every one answers null on
       * its own failure: the Redis-backed ones when Redis is down, the
       * ClickHouse-backed summary when the query fails. null is rendered
       * as "unknown", never as 0 - "nothing was refused" and "we could
       * not count" are different diagnoses.
       */
      const [
        projectBytesUsedToday,
        applicationBytesUsedThisMonth,
        refusalsLast24h,
        dropsLast24h,
        activity,
      ]: [
        number | null,
        number | null,
        Array<SessionReplayRefusalCount> | null,
        Array<SessionReplayDropCount> | null,
        SessionReplayApplicationActivitySummary,
      ] = await Promise.all([
        SessionReplayUsage.getProjectBytesUsedToday(projectId),
        SessionReplayUsage.getApplicationBytesUsedThisMonth({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
        }),
        appIdentifier
          ? SessionReplayHealthCounters.readRefusalsLast24h({
              projectId: projectId,
              appIdentifier: appIdentifier,
            })
          : Promise.resolve(null),
        appIdentifier
          ? SessionReplayHealthCounters.readDropsLast24h({
              projectId: projectId,
              appIdentifier: appIdentifier,
            })
          : Promise.resolve(null),
        SessionReplayReadService.getApplicationActivitySummary({
          projectId: projectId,
          rumApplicationId: rumApplicationId,
        }),
      ]);

      /*
       * Same env var, same default, as the value the ingest gate enforces
       * (App Telemetry Config). The default is a shared constant so the
       * number shown here cannot drift from the number enforced there.
       */
      const dailyByteLimit: number = parseIntEnvVar(
        "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
        DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
      );

      const applicationView: JSONObject = application as unknown as JSONObject;

      const toIsoOrNull: (value: unknown) => string | null = (
        value: unknown,
      ): string | null => {
        if (value instanceof Date) {
          return Number.isFinite(value.getTime()) ? value.toISOString() : null;
        }

        if (typeof value === "string" && value.length > 0) {
          const parsed: number = Date.parse(value);

          return Number.isFinite(parsed)
            ? new Date(parsed).toISOString()
            : null;
        }

        return null;
      };

      const retentionInDays: unknown =
        applicationView["sessionReplayRetentionInDays"];

      return Response.sendJsonObjectResponse(req, res, {
        isProjectAllowed: Boolean(
          (project as unknown as JSONObject | null)?.["isSessionReplayAllowed"],
        ),
        isApplicationEnabled: Boolean(
          applicationView["isSessionReplayEnabled"],
        ),
        appIdentifier: appIdentifier,
        allowedOrigins: (applicationView["sessionReplayAllowedOrigins"] ||
          []) as JSONArray,
        samplePercentage: Number(
          applicationView["sessionReplaySamplePercentage"] || 0,
        ),
        captureTrigger: String(
          applicationView["sessionReplayCaptureTrigger"] || "",
        ),
        lastChunkReceivedAt:
          (applicationView["sessionReplayLastChunkReceivedAt"] as string) ||
          null,
        budgetExceededAt:
          (applicationView["sessionReplayBudgetExceededAt"] as string) || null,
        /* null = counter unreachable; render as unknown, never as zero. */
        projectBytesUsedToday: projectBytesUsedToday,
        dailyByteLimit: dailyByteLimit,
        applicationBytesUsedThisMonth: applicationBytesUsedThisMonth,
        monthlyBudgetInGB:
          (applicationView["sessionReplayMonthlyBudgetInGB"] as number) ?? null,

        /*
         * ---- Additive: the rest of RecordingHealthStatus. ----
         * Every timestamp is ISO-8601 or null; every counter is a number
         * or null (unknown). The Dashboard parses this with
         * parseRecordingHealthStatus and diagnoses it with
         * diagnoseRecordingHealth.
         */
        consentMode: String(applicationView["sessionReplayConsentMode"] || ""),
        maskingMode: String(applicationView["sessionReplayMaskingMode"] || ""),
        retentionInDays:
          typeof retentionInDays === "number" &&
          Number.isFinite(retentionInDays)
            ? retentionInDays
            : null,
        publishedRecorderVersion:
          SessionReplayReadService.getPublishedRecorderVersion(),
        lastConfigFetchAt: toIsoOrNull(applicationView["lastSeenAt"]),
        lastSessionStartedAt: activity.lastSessionStartedAt
          ? activity.lastSessionStartedAt.toISOString()
          : null,
        sessionsLast24h: activity.sessionsLast24h,
        playableSessionsLast24h: activity.playableSessionsLast24h,
        /*
         * What the newest session's recorder said it could capture.
         *
         * This is the row the docs point operators at for spotting a stale
         * cached recorder artifact ("click labels: no"); without it the
         * health card and the installation test both said "not reported
         * yet" for every application forever, which reads as a bug rather
         * than as information. null (not []) when there is no session, when
         * the newest one predates the attribute, or when the query failed -
         * all three are "we cannot say", never "this recorder can do
         * nothing". It rides on the last-session query the summary already
         * runs, so the row costs no extra ClickHouse round trip.
         */
        recorderCapabilities:
          activity.recorderCapabilities as unknown as JSONArray | null,
        refusalsLast24h: refusalsLast24h as unknown as JSONArray | null,
        /*
         * Kept apart from refusals: a refusal was answered to the
         * recorder, a drop happened after a 202 inside the worker. "12
         * chunks dropped after acceptance: scrub-incomplete" is a
         * different sentence from "212 uploads refused".
         */
        dropsLast24h: dropsLast24h as unknown as JSONArray | null,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

/*
 * "Record the next session for this user."
 *
 * One route, three actions, because all three are the same tiny
 * conversation with one Redis key: set arms a 24h one-shot target for a
 * named end-user reference, clear disarms it, status reads it. The
 * response is always the resulting { isPending }.
 *
 * The guard requires EDIT on the application, not the session-replay READ
 * permission: arming this causes a recording of a named person to be
 * made, which is a capture-policy write - the same class of action as
 * flipping the enable flag - and a reviewer who may only WATCH recordings
 * must not be able to order new ones.
 */
const requireSessionReplayTargetAccess: Array<RequestHandler> = [
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: withProductLevelsOf({
      products: [ProductKey.Rum],
      permissions: [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.TelemetryAdmin,
        Permission.EditRumApplication,
      ],
    }),
  }),
];

router.post(
  "/telemetry/rum/session-replay/target",
  ...requireSessionReplayTargetAccess,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const databaseProps: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!databaseProps?.tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Invalid Project ID"),
        );
      }

      assertSessionReplayPlan(databaseProps);

      const projectId: ObjectID = databaseProps.tenantId;
      const body: JSONObject = req.body as JSONObject;

      const rumApplicationId: ObjectID = readObjectIdFromBody(
        body,
        "rumApplicationId",
      );

      const action: unknown = body["action"];

      if (action !== "set" && action !== "clear" && action !== "status") {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            'action must be one of "set", "clear" or "status".',
          ),
        );
      }

      const userRef: unknown = body["userRef"];

      if (!SessionReplayTargeting.isUsableUserRef(userRef)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "userRef must be a non-empty string of at most 512 characters.",
          ),
        );
      }

      await assertSessionReplayApplicationAccess({
        projectId: projectId,
        rumApplicationId: rumApplicationId,
        databaseProps: databaseProps,
        permissions: withProductLevelsOf({
          products: [ProductKey.Rum],
          permissions: [
            Permission.ProjectOwner,
            Permission.ProjectAdmin,
            Permission.TelemetryAdmin,
            Permission.EditRumApplication,
          ],
        }),
      });

      /*
       * The Redis key is scoped by the application's ingest identifier -
       * the name the recorder introduces itself with - not by the row id
       * the dashboard holds, so resolve one from the other here.
       */
      const application: RumApplication | null =
        await RumApplicationService.findOneBy({
          query: {
            _id: rumApplicationId.toString(),
            projectId: projectId,
          },
          select: {
            _id: true,
            appIdentifier: true,
          },
          props: {
            isRoot: true,
          },
        });

      const appIdentifier: string = String(
        (application as unknown as JSONObject | null)?.["appIdentifier"] || "",
      );

      if (!application || !appIdentifier) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("RUM application not found."),
        );
      }

      const target: {
        projectId: ObjectID;
        appIdentifier: string;
        userRef: string;
      } = {
        projectId: projectId,
        appIdentifier: appIdentifier,
        userRef: userRef,
      };

      let isPending: boolean = false;

      if (action === "set") {
        await SessionReplayTargeting.setTarget(target);
        isPending = true;
      } else if (action === "clear") {
        await SessionReplayTargeting.clearTarget(target);
        isPending = false;
      } else {
        isPending = await SessionReplayTargeting.isTargetPending(target);
      }

      return Response.sendJsonObjectResponse(req, res, {
        isPending: isPending,
      });
    } catch (err: unknown) {
      next(err);
    }
  },
);

export default router;
