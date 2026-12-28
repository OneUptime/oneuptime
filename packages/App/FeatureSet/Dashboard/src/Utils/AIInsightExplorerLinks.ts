import Dictionary from "Common/Types/Dictionary";
import Route from "Common/Types/API/Route";
import AIInsightType from "Common/Types/AI/AIInsightType";
import IconProp from "Common/Types/Icon/IconProp";
import TimeRange from "Common/Types/Time/TimeRange";
import {
  TRACE_SPAN_TYPE_URL_PARAM,
  TraceSpanType,
} from "Common/Types/Telemetry/TraceSpanType";
import RouteMap, { RouteUtil } from "./RouteMap";
import PageMap from "./PageMap";
import { AIInsightResource, getAIInsightResource } from "./AIInsightResource";
import { ProfilesUrlState, buildProfilesRoute } from "./ProfilesUrlState";
/*
 * Sibling-relative on purpose: the `Common` package specifier resolves
 * through App/node_modules, which may symlink a checkout that predates
 * this module; the relative path always resolves the sibling source this
 * branch ships with (identical to the specifier once merged).
 */
import {
  CrossSignalQueryParams,
  TelemetryCrossSignalScope,
  toLogsExplorerQueryParams,
  toMetricsExplorerQueryParams,
  toTracesExplorerQueryParams,
} from "../../../../../Common/Utils/Telemetry/CrossSignalScope";

/*
 * Deep links from an AI insight to the explorer that can prove or disprove
 * it. Every deterministic detector (Common/Server/Utils/AI/SRE/Insights/
 * Detectors) maps 1:1 to one explorer surface:
 *
 *   MetricDrift            -> metric explorer (metricQueries for the metric
 *                             name + the week-over-week comparison window)
 *   ErrorLogSpike          -> logs explorer (Error/Fatal severities +
 *                             service scope + the spike window)
 *   TraceLatencyRegression -> traces explorer (service scope + the recent
 *                             p99 window)
 *   NewException /         -> the exception group's own detail page when
 *   ExceptionSpike            the insight stores its telemetryExceptionId,
 *                             else the exceptions list scoped to the
 *                             service + a detection-sized window
 *   TraceSlowOperation /   -> traces explorer: the service, the operation
 *   TraceFailingOperation /   (its span name) and the hour it was read in -
 *   TraceMissingTracing       only its failed spans for a failing one
 *   ExceptionMissingStackTrace -> the exceptions list scoped to the service
 *                             over the day the finding read
 *   LogErrorPattern /      -> logs explorer: the service, the hour it was
 *   LogNoisyPattern /         read in and the message's own words (at
 *   LogMissingLogging         Error and Fatal for an error log); a failure
 *                             that writes no log line opens its failed
 *                             spans in the traces explorer instead
 *   MetricHighCardinality /-> metric explorer: the metric, the service and
 *   MetricHistogramBuckets    the hour it was read in - or, for metric names
 *                             with ids in them, the metric list searched for
 *                             them in the service
 *   MetricMissingMetrics / -> traces explorer: the service's spans of the
 *   MetricMissingRequestMetrics hour, the operations (the requests) its
 *                             metrics would measure
 *
 * An insight about something else than a service - a host, a cluster, a
 * function - opens its explorer on that resource, never on the service that
 * is called the same (AIInsightResource).
 *
 * Everything here is pure (no network, no React) so App/Tests/Dashboard can
 * exercise the whole matrix in plain Node.
 */

/*
 * Detection-window sizes, mirroring the detector constants the client
 * cannot import (Common/Server is server-only):
 *  - ErrorLogSpikeDetector.ERROR_LOG_SPIKE_RECENT_WINDOW_MINUTES (the
 *    evidence's own windowMinutes wins when present),
 *  - TraceLatencyRegressionDetector.LATENCY_RECENT_WINDOW_HOURS,
 *  - MetricDriftDetector's week-over-week comparison (both weeks, so the
 *    drift is visible on the chart rather than just the drifted level),
 *  - the exception detectors' 24-hour novelty/baseline window,
 *  - DeployRegressionDetector: the windows before and after the deploy,
 *    which it checks 30 to 90 minutes after the deploy.
 */
export const ERROR_LOG_SPIKE_DEFAULT_WINDOW_MINUTES: number = 60;
export const LATENCY_REGRESSION_WINDOW_MINUTES: number = 60;
export const METRIC_DRIFT_WINDOW_MINUTES: number = 14 * 24 * 60;
export const EXCEPTION_INSIGHT_WINDOW_MINUTES: number = 24 * 60;
export const DEPLOY_REGRESSION_WINDOW_MINUTES: number = 2 * 60;
export const FEATURE_FLAG_REGRESSION_WINDOW_MINUTES: number = 60;
// Common/Utils/Logs/LogInsight's LOG_INSIGHT_WINDOW_MINUTES (pinned in tests).
export const LOG_FINDING_WINDOW_MINUTES: number = 60;
// Utils/Metrics/MetricInsight: each look reads one whole hour.
export const METRIC_INSIGHT_WINDOW_MINUTES: number = 60;
// LLM quality/loop/cost detectors: recent 1-hour detection window.
export const LLM_INSIGHT_WINDOW_MINUTES: number = 60;
// RUM UX detectors: 1h for frustration/vitals, 6h for product funnels.
export const RUM_FRUSTRATION_WINDOW_MINUTES: number = 60;
export const RUM_WEB_VITALS_WINDOW_MINUTES: number = 60;
export const PRODUCT_FUNNEL_WINDOW_MINUTES: number = 6 * 60;

// What a metric name's parts are joined by: not words a search finds it by.
const METRIC_NAME_SEPARATORS: RegExp = /[._\-/:]/g;

/*
 * The severities ErrorLogSpikeDetector counts
 * (ErrorLogSpikeDetector.ERROR_LOG_SEVERITIES — server-only module).
 */
export const ERROR_LOG_SPIKE_SEVERITIES: Array<string> = ["Error", "Fatal"];

/*
 * The service resource attribute logs/spans/metrics carry at ingest — the
 * degraded (no-ObjectID) service scope. Deliberately a local literal
 * rather than an import of MetricsCrossSignalPivot's identical export:
 * that module's graph reaches ModelAPI and its React component imports,
 * which this pure util must stay free of. The jest suite pins the two
 * constants equal.
 */
export const SERVICE_NAME_ATTRIBUTE_KEY: string = "resource.service.name";

export type InsightExplorerTarget =
  | "metrics"
  | "logs"
  | "traces"
  | "exceptions"
  | "profiles"
  | "rum";

/**
 * The insight fields the link builder reads. All optional and
 * string-tolerant on purpose: rows arrive from JSON, so any field can be
 * absent or malformed, and the builder must degrade instead of crash.
 */
export interface AIInsightExplorerLinkInput {
  /** The model's insightType — may be an unknown string on a new detector. */
  insightType?: string | undefined;
  serviceName?: string | undefined;
  /**
   * Service ObjectID string: the model's telemetryServiceId. When absent the
   * scope degrades to a `resource.service.name` attribute filter (logs/traces
   * carry resource attributes under that key at ingest) or, for the
   * exceptions list — which has no name-shaped filter — to a reported drop.
   */
  serviceId?: string | undefined;
  /**
   * What the insight is about, by its kind and ID: the model's resourceType
   * and resourceId. A resource that is no service is what the link is scoped
   * to, and serviceId and serviceName are not read.
   */
  resourceType?: string | undefined;
  resourceId?: string | undefined;
  /** NewException / ExceptionSpike: the exception group behind the insight. */
  telemetryExceptionId?: string | undefined;
  /** MetricDrift: the drifting metric's name. */
  metricName?: string | undefined;
  /** Anchor for the detection window. JSON rows may carry it as a string. */
  lastSeenAt?: Date | string | undefined;
  /** ErrorLogSpike: evidence.logSpike.windowMinutes when available. */
  spikeWindowMinutes?: number | undefined;
  /**
   * ProfileHotspot: the slow function and the window it was read in
   * (evidence.profile), when the caller has them. Without them the link
   * opens the service's profiles.
   */
  profile?:
    | {
        functionName?: string | undefined;
        fileName?: string | undefined;
        profileType?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
  /**
   * Traces' findings: the operation and the hour it was read in
   * (evidence.trace), when the caller has them. Without them the link opens
   * the service's spans around when it was last seen.
   */
  trace?:
    | {
        operationName?: string | undefined;
        kind?: string | undefined;
        gap?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
  /**
   * Metrics' findings: the metric - or the name pattern its names share -
   * and the hour it was read in (evidence.metric), when the caller has
   * them. Without them the link opens the service's metrics around when it
   * was last seen.
   */
  metric?:
    | {
        metricName?: string | undefined;
        kind?: string | undefined;
        shape?: string | undefined;
        namePattern?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
  /**
   * Logs' findings: the message's own words, its severities, and the hour
   * it was read in (evidence.log), when the caller has them - and, for a
   * failure that writes no log line, its operation. Without them the link
   * opens the service's logs around when it was last seen.
   */
  log?:
    | {
        kind?: string | undefined;
        gap?: string | undefined;
        searchText?: string | undefined;
        severities?: Array<string> | undefined;
        operationName?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
  /** RUM frustration spike evidence fields for deep-linking into Session Replay. */
  rumFrustration?:
    | {
        rumApplicationId?: string | undefined;
        route?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
  /** RUM Web Vitals regression evidence fields for deep-linking into the RUM overview. */
  rumWebVitals?:
    | {
        rumApplicationId?: string | undefined;
        metricName?: string | undefined;
        route?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
  /** Product analytics funnel drop evidence fields for deep-linking into Funnels. */
  productFunnel?:
    | {
        rumApplicationId?: string | undefined;
        savedViewId?: string | undefined;
        windowStartTime?: string | undefined;
        windowEndTime?: string | undefined;
      }
    | undefined;
}

export interface AIInsightExplorerLink {
  target: InsightExplorerTarget;
  /** Button/affordance title, e.g. "Investigate in Logs". */
  label: string;
  icon: IconProp;
  route: Route;
  /*
   * Scope-field names the target grammar could not carry
   * (TelemetryCrossSignalScope key names, e.g. "serviceIds") — surface via
   * MetricsCrossSignalPivot.formatDroppedScopeHint, never silently.
   */
  dropped: Array<string>;
}

export interface InsightDetectionWindow {
  startTime: Date;
  endTime: Date;
}

function toValidDate(value: Date | string | undefined): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  if (isNaN(date.getTime())) {
    return null;
  }

  return date;
}

function trimmedOrNull(value: string | undefined): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  return trimmed.length > 0 ? trimmed : null;
}

type GetInsightDetectionWindowFunction = (args: {
  insightType?: string | undefined;
  lastSeenAt?: Date | string | undefined;
  spikeWindowMinutes?: number | undefined;
}) => InsightDetectionWindow | null;

/**
 * The [lastSeenAt - detectionWindow, lastSeenAt] window for one insight —
 * the slice of telemetry the detector actually looked at. Null when the
 * insight type is unknown or the anchor date is absent/unparseable, so a
 * link still builds (window-less) instead of pinning a garbage range.
 */
export const getInsightDetectionWindow: GetInsightDetectionWindowFunction =
  (args: {
    insightType?: string | undefined;
    lastSeenAt?: Date | string | undefined;
    spikeWindowMinutes?: number | undefined;
  }): InsightDetectionWindow | null => {
    const endTime: Date | null = toValidDate(args.lastSeenAt);

    if (!endTime) {
      return null;
    }

    let windowMinutes: number;

    switch (args.insightType) {
      case AIInsightType.ErrorLogSpike:
        windowMinutes =
          typeof args.spikeWindowMinutes === "number" &&
          Number.isFinite(args.spikeWindowMinutes) &&
          args.spikeWindowMinutes > 0
            ? args.spikeWindowMinutes
            : ERROR_LOG_SPIKE_DEFAULT_WINDOW_MINUTES;
        break;
      case AIInsightType.TraceLatencyRegression:
      case AIInsightType.TraceSlowOperation:
      case AIInsightType.TraceFailingOperation:
      case AIInsightType.TraceMissingTracing:
        windowMinutes = LATENCY_REGRESSION_WINDOW_MINUTES;
        break;
      // Logs' findings read one hour (Utils/Logs/LogInsight).
      case AIInsightType.LogErrorPattern:
      case AIInsightType.LogMissingLogging:
      case AIInsightType.LogNoisyPattern:
        windowMinutes = LOG_FINDING_WINDOW_MINUTES;
        break;
      case AIInsightType.MetricHighCardinality:
      case AIInsightType.MetricHistogramBuckets:
      case AIInsightType.MetricMissingMetrics:
      case AIInsightType.MetricMissingRequestMetrics:
        windowMinutes = METRIC_INSIGHT_WINDOW_MINUTES;
        break;
      case AIInsightType.DeployRegression:
        windowMinutes = DEPLOY_REGRESSION_WINDOW_MINUTES;
        break;
      case AIInsightType.LlmBadAnswerSpike:
      case AIInsightType.LlmToolLoop:
      case AIInsightType.LlmCostRegression:
        windowMinutes = LLM_INSIGHT_WINDOW_MINUTES;
        break;
      case AIInsightType.FeatureFlagRegression:
        windowMinutes = FEATURE_FLAG_REGRESSION_WINDOW_MINUTES;
        break;
      case AIInsightType.MetricDrift:
        windowMinutes = METRIC_DRIFT_WINDOW_MINUTES;
        break;
      case AIInsightType.NewException:
      case AIInsightType.ExceptionSpike:
      case AIInsightType.ExceptionMissingStackTrace:
        windowMinutes = EXCEPTION_INSIGHT_WINDOW_MINUTES;
        break;
      case AIInsightType.RumFrustrationSpike:
        windowMinutes = RUM_FRUSTRATION_WINDOW_MINUTES;
        break;
      case AIInsightType.RumWebVitalsRegression:
        windowMinutes = RUM_WEB_VITALS_WINDOW_MINUTES;
        break;
      case AIInsightType.ProductFunnelDrop:
        windowMinutes = PRODUCT_FUNNEL_WINDOW_MINUTES;
        break;
      default:
        return null;
    }

    return {
      startTime: new Date(endTime.getTime() - windowMinutes * 60 * 1000),
      endTime: endTime,
    };
  };

type EncodeRouteQueryParamValueFunction = (value: string) => string;

/**
 * Route-safe single encoding for one query-param value. encodeURIComponent
 * alone is almost sufficient: its unreserved set (A-Z a-z 0-9 - _ . ! ~ * '
 * ( )) sits inside Route's character whitelist except for "~", which it
 * leaves bare and Route's setter rejects with a throw. Escape the tilde by
 * hand so a "svc~canary" service or metric name builds a working link:
 * every target explorer parses its params through URLSearchParams (a
 * single decode), which turns %7E back into "~". Exported so the jest
 * suite can pin this whitelist agreement.
 */
export const encodeRouteQueryParamValue: EncodeRouteQueryParamValueFunction = (
  value: string,
): string => {
  return encodeURIComponent(value).replace(/~/g, "%7E");
};

/*
 * Append query params to a route, encoding each value exactly once. Null —
 * the same guard ExceptionCorrelation's link builder uses — if Route still
 * rejects a value: these builders run inside row renderers, so a hostile
 * insight field must yield "no link", never a throw out of render.
 */
function withQueryParams(
  route: Route,
  params: Dictionary<string>,
): Route | null {
  const keys: Array<string> = Object.keys(params);

  if (keys.length === 0) {
    return route;
  }

  const encoded: Dictionary<string> = {};

  for (const key of keys) {
    encoded[key] = encodeRouteQueryParamValue(params[key] as string);
  }

  try {
    const result: Route = new Route(route.toString());
    result.addQueryParams(encoded);

    return result;
  } catch {
    return null;
  }
}

type InsightServiceScope = Pick<
  TelemetryCrossSignalScope,
  "serviceIds" | "resourceFacetSelections" | "attributes"
>;

/*
 * Service scope for the logs/traces serializers: the service's ObjectID when
 * the insight has one, else the name as a verbatim `resource.service.name`
 * attribute (the same degradation MetricsCrossSignalPivot uses — logs and
 * spans store resource attributes under that key), else nothing. A resource
 * that is no service goes by its kind's own filter - by its ID alone where
 * the explorers have none for the kind.
 */
function buildServiceScope(
  input: AIInsightExplorerLinkInput,
): InsightServiceScope {
  const resource: AIInsightResource | null = getAIInsightResource(input);

  if (resource) {
    return resource.facetKey
      ? { resourceFacetSelections: { [resource.facetKey]: [resource.id] } }
      : { serviceIds: [resource.id] };
  }

  const serviceId: string | null = trimmedOrNull(input.serviceId);

  if (serviceId) {
    return { serviceIds: [serviceId] };
  }

  const serviceName: string | null = trimmedOrNull(input.serviceName);

  if (serviceName) {
    return { attributes: { [SERVICE_NAME_ATTRIBUTE_KEY]: serviceName } };
  }

  return {};
}

type BuildMetricExplorerRouteFunction = (args: {
  metricName?: string | undefined;
  serviceName?: string | undefined;
  lastSeenAt?: Date | string | undefined;
  /*
   * The window to open on, when the insight says which: the hour a Metrics
   * finding was read in. Without it, the metric-drift comparison window.
   */
  window?: InsightDetectionWindow | null | undefined;
}) => Route | null;

/**
 * Metric-explorer route for one metric name over the metric-drift
 * comparison window (both weeks, so the drift itself is on screen) - or
 * over the window the caller names. Used for the MetricDrift investigate
 * action AND to linkify a bare metricName fact. Null when there is no
 * usable metric name.
 */
export const buildMetricExplorerRoute: BuildMetricExplorerRouteFunction =
  (args: {
    metricName?: string | undefined;
    serviceName?: string | undefined;
    lastSeenAt?: Date | string | undefined;
    window?: InsightDetectionWindow | null | undefined;
  }): Route | null => {
    const metricName: string | null = trimmedOrNull(args.metricName);

    if (!metricName) {
      return null;
    }

    const window: InsightDetectionWindow | null =
      args.window ||
      getInsightDetectionWindow({
        insightType: AIInsightType.MetricDrift,
        lastSeenAt: args.lastSeenAt,
      });

    const serviceName: string | null = trimmedOrNull(args.serviceName);

    const scope: TelemetryCrossSignalScope = {};

    if (serviceName) {
      /*
       * Metric rows carry the service as the `resource.service.name`
       * attribute at ingest, so unlike the logs/traces targets no ObjectID
       * resolution is needed here.
       */
      scope.attributes = { [SERVICE_NAME_ATTRIBUTE_KEY]: serviceName };
    }

    if (window) {
      scope.startTime = window.startTime;
      scope.endTime = window.endTime;
    }

    const serialized: CrossSignalQueryParams = toMetricsExplorerQueryParams(
      scope,
      metricName,
    );

    return withQueryParams(
      RouteUtil.populateRouteParams(RouteMap[PageMap.METRIC_VIEW] as Route),
      serialized.params,
    );
  };

/*
 * The traces explorer on a Traces finding: its service, its operation and
 * the hour it was read in, and only the failed spans of a failing operation
 * (or of one whose failures say nothing about why). Facets as the explorer's
 * own sidebar writes them: one [key, value] pair per chip - a single span
 * name matches as a substring, as a typed name does - and a Custom range
 * with its start and end. A service whose id is unknown rides as its
 * resource.service.name attribute, as every other trace link does.
 */
function buildTraceFindingLink(
  input: AIInsightExplorerLinkInput,
): AIInsightExplorerLink | null {
  const serviceScope: InsightServiceScope = buildServiceScope(input);
  const scopeParams: CrossSignalQueryParams =
    toTracesExplorerQueryParams(serviceScope);

  const filters: Array<[string, string]> = [];

  try {
    const parsed: unknown = JSON.parse(scopeParams.params["filters"] || "[]");

    if (Array.isArray(parsed)) {
      for (const pair of parsed as Array<unknown>) {
        if (
          Array.isArray(pair) &&
          pair.length === 2 &&
          typeof pair[0] === "string" &&
          typeof pair[1] === "string"
        ) {
          filters.push([pair[0], pair[1]]);
        }
      }
    }
  } catch {
    // The scope's own filters are always JSON; nothing to keep otherwise.
  }

  const operationName: string | null = trimmedOrNull(
    input.trace?.operationName,
  );

  if (operationName) {
    filters.push(["name", operationName]);
  }

  const isAboutFailures: boolean =
    input.insightType === AIInsightType.TraceFailingOperation ||
    input.trace?.gap === "SilentFailures";

  if (isAboutFailures) {
    filters.push(["statusCode", "2"]);
  }

  const params: Dictionary<string> = {};

  if (filters.length > 0) {
    params["filters"] = JSON.stringify(filters);
  }

  if (scopeParams.params["search"]) {
    params["search"] = scopeParams.params["search"];
  }

  /*
   * A finding's operation can be any span - a database query or an outbound
   * call as often as a request - and the explorer lists entry spans unless
   * told otherwise, so the operation's own spans are asked for among every
   * span.
   */
  if (operationName) {
    params[TRACE_SPAN_TYPE_URL_PARAM] = TraceSpanType.All;
  }

  const startTime: Date | null = toValidDate(input.trace?.windowStartTime);
  const endTime: Date | null = toValidDate(input.trace?.windowEndTime);
  const window: InsightDetectionWindow | null =
    startTime && endTime && startTime.getTime() < endTime.getTime()
      ? { startTime, endTime }
      : getInsightDetectionWindow({
          insightType: input.insightType,
          lastSeenAt: input.lastSeenAt,
        });

  if (window) {
    params["range"] = TimeRange.CUSTOM;
    params["start"] = window.startTime.toISOString();
    params["end"] = window.endTime.toISOString();
  }

  const route: Route | null = withQueryParams(
    RouteUtil.populateRouteParams(RouteMap[PageMap.TRACES] as Route),
    params,
  );

  if (!route) {
    return null;
  }

  return {
    target: "traces",
    label: "Open in Traces",
    icon: IconProp.RectangleStack,
    route,
    dropped: scopeParams.dropped,
  };
}

/*
 * The logs explorer on a Logs finding: its service, the hour it was read
 * in and the message's own words as a contains-match chip - the words the
 * detector found as written in a line, so the list holds the lines the
 * finding counted - only at Error and Fatal for an error log, at the
 * severities it was logged at for a noisy one. A failure that writes no
 * log line has no lines to show: it opens its operation's failed spans in
 * the traces explorer, the requests that failed silently.
 */
function buildLogFindingLink(
  input: AIInsightExplorerLinkInput,
): AIInsightExplorerLink | null {
  if (input.log?.gap === "SilentFailures" && input.log.operationName) {
    return buildTraceFindingLink({
      ...input,
      trace: {
        operationName: input.log.operationName,
        gap: "SilentFailures",
        windowStartTime: input.log.windowStartTime,
        windowEndTime: input.log.windowEndTime,
      },
    });
  }

  const serviceScope: InsightServiceScope = buildServiceScope(input);
  const startTime: Date | null = toValidDate(input.log?.windowStartTime);
  const endTime: Date | null = toValidDate(input.log?.windowEndTime);
  const window: InsightDetectionWindow | null =
    startTime && endTime && startTime.getTime() < endTime.getTime()
      ? { startTime, endTime }
      : getInsightDetectionWindow({
          insightType: input.insightType,
          lastSeenAt: input.lastSeenAt,
        });

  const severityTexts: Array<string> =
    input.insightType === AIInsightType.LogErrorPattern
      ? [...ERROR_LOG_SPIKE_SEVERITIES]
      : input.insightType === AIInsightType.LogNoisyPattern
        ? (input.log?.severities || []).filter((severity: string): boolean => {
            return typeof severity === "string" && severity.trim().length > 0;
          })
        : [];

  const searchText: string | null =
    input.insightType === AIInsightType.LogMissingLogging
      ? null
      : trimmedOrNull(input.log?.searchText);

  const scope: TelemetryCrossSignalScope = {
    ...serviceScope,
    ...(severityTexts.length > 0 ? { severityTexts } : {}),
    ...(searchText ? { bodyContains: searchText } : {}),
    startTime: window?.startTime,
    endTime: window?.endTime,
  };

  const serialized: CrossSignalQueryParams = toLogsExplorerQueryParams(scope);

  const route: Route | null = withQueryParams(
    RouteUtil.populateRouteParams(RouteMap[PageMap.LOGS] as Route),
    serialized.params,
  );

  if (!route) {
    return null;
  }

  return {
    target: "logs",
    label: "Open in Logs",
    icon: IconProp.Logs,
    route,
    dropped: serialized.dropped,
  };
}

/*
 * The window a finding's evidence says it was read in, when it says a
 * whole one; null otherwise.
 */
export function getEvidenceWindow(data: {
  windowStartTime?: string | undefined;
  windowEndTime?: string | undefined;
}): InsightDetectionWindow | null {
  const startTime: Date | null = toValidDate(data.windowStartTime);
  const endTime: Date | null = toValidDate(data.windowEndTime);

  return startTime && endTime && startTime.getTime() < endTime.getTime()
    ? { startTime, endTime }
    : null;
}

/*
 * The part of a metric name pattern a search can find its names by: its
 * longest stretch between the ids ("job.{id}.duration" -> ".duration",
 * "orders_{id}_total" -> "orders_"), or null when nothing long enough is
 * left.
 */
export function getMetricNamePatternSearch(
  namePattern: string | undefined,
): string | null {
  const parts: Array<string> = (namePattern || "")
    .split("{id}")
    .map((part: string): string => {
      return part.trim();
    })
    .filter((part: string): boolean => {
      return part.replace(METRIC_NAME_SEPARATORS, "").length >= 2;
    })
    .sort((a: string, b: string): number => {
      return b.length - a.length;
    });

  return parts[0] || null;
}

/*
 * The explorer a Metrics finding is proven or disproven in: the metric in
 * the metric explorer, for the service and the hour it was read in; for
 * metric names with ids in them, the metric list searched for those names
 * in the service; and for a service that sends no metrics, or none for its
 * requests, its spans of the hour - the operations its metrics would
 * measure (the traces explorer lists the spans where work enters a
 * service: its requests).
 */
function buildMetricFindingLink(
  input: AIInsightExplorerLinkInput,
): AIInsightExplorerLink | null {
  const window: InsightDetectionWindow | null =
    getEvidenceWindow(input.metric || {}) ||
    getInsightDetectionWindow({
      insightType: input.insightType,
      lastSeenAt: input.lastSeenAt,
    });
  const serviceScope: InsightServiceScope = buildServiceScope(input);

  if (
    input.insightType === AIInsightType.MetricMissingMetrics ||
    input.insightType === AIInsightType.MetricMissingRequestMetrics
  ) {
    const serialized: CrossSignalQueryParams = toTracesExplorerQueryParams({
      ...serviceScope,
      startTime: window?.startTime,
      endTime: window?.endTime,
    });

    const route: Route | null = withQueryParams(
      RouteUtil.populateRouteParams(RouteMap[PageMap.TRACES] as Route),
      serialized.params,
    );

    return route
      ? {
          target: "traces",
          label: "Open in Traces",
          icon: IconProp.RectangleStack,
          route,
          dropped: serialized.dropped,
        }
      : null;
  }

  if (input.metric?.shape === "Name") {
    const params: Dictionary<string> = {};
    const search: string | null = getMetricNamePatternSearch(
      input.metric.namePattern,
    );
    const serviceId: string | null = trimmedOrNull(input.serviceId);
    const dropped: Array<string> = [];

    if (search) {
      params["search"] = search;
    }

    if (serviceId) {
      params["filters"] = JSON.stringify([["primaryEntityId", serviceId]]);
    } else if (trimmedOrNull(input.serviceName)) {
      dropped.push("serviceIds");
    }

    if (window) {
      params["range"] = TimeRange.CUSTOM;
      params["start"] = window.startTime.toISOString();
      params["end"] = window.endTime.toISOString();
    }

    const route: Route | null = withQueryParams(
      RouteUtil.populateRouteParams(RouteMap[PageMap.METRICS] as Route),
      params,
    );

    return route
      ? {
          target: "metrics",
          label: "Open in Metrics",
          icon: IconProp.ChartBar,
          route,
          dropped,
        }
      : null;
  }

  const metricName: string | null = trimmedOrNull(
    input.metric?.metricName || input.metricName,
  );

  if (!metricName) {
    return null;
  }

  const serialized: CrossSignalQueryParams = toMetricsExplorerQueryParams(
    {
      ...serviceScope,
      startTime: window?.startTime,
      endTime: window?.endTime,
    },
    metricName,
  );

  const route: Route | null = withQueryParams(
    RouteUtil.populateRouteParams(RouteMap[PageMap.METRIC_VIEW] as Route),
    serialized.params,
  );

  return route
    ? {
        target: "metrics",
        label: "Open in Metrics",
        icon: IconProp.ChartBar,
        route,
        dropped: serialized.dropped,
      }
    : null;
}

type BuildInsightInvestigationLinkFunction = (
  input: AIInsightExplorerLinkInput,
) => AIInsightExplorerLink | null;

/**
 * The per-insight-type "Investigate in explorer" deep link. Null — never a
 * throw, never a broken route — when the insight type is unknown or the
 * type's essential field is missing (e.g. a MetricDrift row with no metric
 * name).
 */
export const buildInsightInvestigationLink: BuildInsightInvestigationLinkFunction =
  (input: AIInsightExplorerLinkInput): AIInsightExplorerLink | null => {
    switch (input.insightType) {
      // A table's rows or a data check's value are series too, and it names which.
      case AIInsightType.DataDrift:
      case AIInsightType.MetricDrift: {
        const route: Route | null = buildMetricExplorerRoute({
          metricName: input.metricName,
          serviceName: input.serviceName,
          lastSeenAt: input.lastSeenAt,
        });

        if (!route) {
          return null;
        }

        return {
          target: "metrics",
          label: "Investigate in Metrics",
          icon: IconProp.ChartBar,
          route,
          dropped: [],
        };
      }

      case AIInsightType.ErrorLogSpike: {
        const window: InsightDetectionWindow | null = getInsightDetectionWindow(
          {
            insightType: input.insightType,
            lastSeenAt: input.lastSeenAt,
            spikeWindowMinutes: input.spikeWindowMinutes,
          },
        );

        const serviceScope: InsightServiceScope = buildServiceScope(input);

        const scope: TelemetryCrossSignalScope = {
          severityTexts: [...ERROR_LOG_SPIKE_SEVERITIES],
          ...serviceScope,
          startTime: window?.startTime,
          endTime: window?.endTime,
        };

        const serialized: CrossSignalQueryParams =
          toLogsExplorerQueryParams(scope);

        const route: Route | null = withQueryParams(
          RouteUtil.populateRouteParams(RouteMap[PageMap.LOGS] as Route),
          serialized.params,
        );

        if (!route) {
          return null;
        }

        return {
          target: "logs",
          label: "Investigate in Logs",
          icon: IconProp.Logs,
          route,
          dropped: serialized.dropped,
        };
      }

      // A deploy, feature-flag, or LLM span insight is investigated in its service's spans.
      case AIInsightType.TraceLatencyRegression:
      case AIInsightType.DeployRegression:
      case AIInsightType.FeatureFlagRegression:
      case AIInsightType.LlmBadAnswerSpike:
      case AIInsightType.LlmToolLoop:
      case AIInsightType.LlmCostRegression: {
        const window: InsightDetectionWindow | null = getInsightDetectionWindow(
          {
            insightType: input.insightType,
            lastSeenAt: input.lastSeenAt,
          },
        );

        const serviceScope: InsightServiceScope = buildServiceScope(input);

        const scope: TelemetryCrossSignalScope = {
          ...serviceScope,
          startTime: window?.startTime,
          endTime: window?.endTime,
        };

        const serialized: CrossSignalQueryParams =
          toTracesExplorerQueryParams(scope);

        const route: Route | null = withQueryParams(
          RouteUtil.populateRouteParams(RouteMap[PageMap.TRACES] as Route),
          serialized.params,
        );

        if (!route) {
          return null;
        }

        return {
          target: "traces",
          label: "Investigate in Traces",
          icon: IconProp.RectangleStack,
          route,
          dropped: serialized.dropped,
        };
      }

      case AIInsightType.NewException:
      case AIInsightType.ExceptionSpike: {
        const exceptionId: string | null = trimmedOrNull(
          input.telemetryExceptionId,
        );

        if (exceptionId) {
          /*
           * The group's own detail page — no scope to lose. The id rides
           * in the route PATH, whose character whitelist a malformed JSON
           * value can violate (Route's setter throws on e.g. spaces or
           * "~"); such a row falls through to the scoped list below
           * instead of throwing out of a row renderer.
           */
          try {
            return {
              target: "exceptions",
              label: "View Exception Group",
              icon: IconProp.Bug,
              route: RouteUtil.populateRouteParams(
                RouteMap[PageMap.EXCEPTIONS_VIEW] as Route,
                { modelId: exceptionId },
              ),
              dropped: [],
            };
          } catch {
            // Unroutable id — the service/window-scoped list still helps.
          }
        }

        /*
         * List fallback (ExceptionsViewer URL grammar): `status=all` keeps
         * resolved/archived groups visible on arrival, `filters` is a JSON
         * array of [facetKey, value] pairs where `primaryEntityId` takes
         * the service ObjectID and a resource's own facet key its ID, and a
         * Custom range needs `range` + `start` + `end`. The list has no
         * name-shaped service filter, so a name without an id is reported
         * dropped rather than compiled into a `primaryEntityId = '<name>'`
         * predicate that would match nothing.
         */
        const params: Dictionary<string> = { status: "all" };
        const dropped: Array<string> = [];

        const resource: AIInsightResource | null = getAIInsightResource(input);
        const entityId: string | null =
          resource?.id || trimmedOrNull(input.serviceId);

        if (entityId) {
          params["filters"] = JSON.stringify([
            [resource?.facetKey || "primaryEntityId", entityId],
          ]);
        } else if (trimmedOrNull(input.serviceName)) {
          dropped.push("serviceIds");
        }

        const window: InsightDetectionWindow | null = getInsightDetectionWindow(
          {
            insightType: input.insightType,
            lastSeenAt: input.lastSeenAt,
          },
        );

        if (window) {
          params["range"] = TimeRange.CUSTOM;
          params["start"] = window.startTime.toISOString();
          params["end"] = window.endTime.toISOString();
        }

        const route: Route | null = withQueryParams(
          RouteUtil.populateRouteParams(
            RouteMap[PageMap.EXCEPTIONS_UNRESOLVED] as Route,
          ),
          params,
        );

        if (!route) {
          return null;
        }

        return {
          target: "exceptions",
          label: "Investigate in Exceptions",
          icon: IconProp.Bug,
          route,
          dropped,
        };
      }

      case AIInsightType.TraceSlowOperation:
      case AIInsightType.TraceFailingOperation:
      case AIInsightType.TraceMissingTracing: {
        return buildTraceFindingLink(input);
      }

      /*
       * A service's exceptions with no stack trace: its unresolved
       * exceptions over the day the finding read - what it counted. The
       * list has no name-shaped service filter: a name that never resolved
       * to an id is reported dropped.
       */
      case AIInsightType.ExceptionMissingStackTrace: {
        const params: Dictionary<string> = {};
        const dropped: Array<string> = [];
        const serviceId: string | null = trimmedOrNull(input.serviceId);

        if (serviceId) {
          params["filters"] = JSON.stringify([["primaryEntityId", serviceId]]);
        } else if (trimmedOrNull(input.serviceName)) {
          dropped.push("serviceIds");
        }

        const window: InsightDetectionWindow | null = getInsightDetectionWindow(
          {
            insightType: input.insightType,
            lastSeenAt: input.lastSeenAt,
          },
        );

        if (window) {
          params["range"] = TimeRange.CUSTOM;
          params["start"] = window.startTime.toISOString();
          params["end"] = window.endTime.toISOString();
        }

        const route: Route | null = withQueryParams(
          RouteUtil.populateRouteParams(
            RouteMap[PageMap.EXCEPTIONS_UNRESOLVED] as Route,
          ),
          params,
        );

        if (!route) {
          return null;
        }

        return {
          target: "exceptions",
          label: "Open in Exceptions",
          icon: IconProp.Bug,
          route,
          dropped,
        };
      }

      case AIInsightType.LogErrorPattern:
      case AIInsightType.LogMissingLogging:
      case AIInsightType.LogNoisyPattern: {
        return buildLogFindingLink(input);
      }

      case AIInsightType.MetricHighCardinality:
      case AIInsightType.MetricHistogramBuckets:
      case AIInsightType.MetricMissingMetrics:
      case AIInsightType.MetricMissingRequestMetrics: {
        return buildMetricFindingLink(input);
      }

      case AIInsightType.ProfileHotspot: {
        /*
         * The Profiler on the slow function, in the window it was found
         * in. The Profiler picks a service by its id alone: a finding with
         * none (a name it cannot carry) opens the Profiler's overview, and
         * says the service was dropped.
         */
        const serviceId: string | null = trimmedOrNull(input.serviceId);

        if (!serviceId) {
          return {
            target: "profiles",
            label: "Open in Profiles",
            icon: IconProp.Fire,
            route: buildProfilesRoute({}),
            dropped: trimmedOrNull(input.serviceName) ? ["serviceIds"] : [],
          };
        }

        const state: ProfilesUrlState = { serviceId };
        const functionName: string | null = trimmedOrNull(
          input.profile?.functionName,
        );

        if (functionName) {
          state.functionName = functionName;

          const fileName: string | null = trimmedOrNull(
            input.profile?.fileName,
          );

          if (fileName) {
            state.fileName = fileName;
          }
        }

        const profileType: string | null = trimmedOrNull(
          input.profile?.profileType,
        );

        if (profileType) {
          state.profileType = profileType;
        }

        const startTime: Date = new Date(input.profile?.windowStartTime || "");
        const endTime: Date = new Date(input.profile?.windowEndTime || "");

        if (
          !Number.isNaN(startTime.getTime()) &&
          !Number.isNaN(endTime.getTime()) &&
          startTime.getTime() < endTime.getTime()
        ) {
          state.startTime = startTime;
          state.endTime = endTime;
        }

        try {
          return {
            target: "profiles",
            label: "Open in Profiles",
            icon: IconProp.Fire,
            route: buildProfilesRoute(state),
            dropped: [],
          };
        } catch {
          // An unroutable value: no action rather than a crash.
          return null;
        }
      }

      case AIInsightType.RumFrustrationSpike: {
        const rumAppId: string | null = trimmedOrNull(
          input.rumFrustration?.rumApplicationId,
        );
        if (rumAppId) {
          try {
            return {
              target: "rum",
              label: "Open in Session Replay",
              icon: IconProp.CursorArrowRays,
              route: RouteUtil.populateRouteParams(
                RouteMap[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY] as Route,
                { modelId: rumAppId },
              ),
              dropped: [],
            };
          } catch {
            // Unroutable id — fall back to the RUM applications list.
          }
        }

        return {
          target: "rum",
          label: "Open in RUM",
          icon: IconProp.Globe,
          route: RouteUtil.populateRouteParams(
            RouteMap[PageMap.RUM_APPLICATIONS] as Route,
          ),
          dropped: trimmedOrNull(input.serviceName) ? ["serviceIds"] : [],
        };
      }

      case AIInsightType.RumWebVitalsRegression: {
        const rumAppId: string | null = trimmedOrNull(
          input.rumWebVitals?.rumApplicationId,
        );
        if (rumAppId) {
          try {
            return {
              target: "rum",
              label: "Open in RUM",
              icon: IconProp.Gauge,
              route: RouteUtil.populateRouteParams(
                RouteMap[PageMap.RUM_APPLICATION_VIEW] as Route,
                { modelId: rumAppId },
              ),
              dropped: [],
            };
          } catch {
            // Unroutable id — fall back to the RUM applications list.
          }
        }

        return {
          target: "rum",
          label: "Open in RUM",
          icon: IconProp.Globe,
          route: RouteUtil.populateRouteParams(
            RouteMap[PageMap.RUM_APPLICATIONS] as Route,
          ),
          dropped: trimmedOrNull(input.serviceName) ? ["serviceIds"] : [],
        };
      }

      case AIInsightType.ProductFunnelDrop: {
        const rumAppId: string | null = trimmedOrNull(
          input.productFunnel?.rumApplicationId,
        );
        if (rumAppId) {
          try {
            const baseRoute: Route = RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_FUNNELS
              ] as Route,
              { modelId: rumAppId },
            );
            const savedViewId: string | null = trimmedOrNull(
              input.productFunnel?.savedViewId,
            );
            const finalRoute: Route | null = savedViewId
              ? withQueryParams(baseRoute, { view: savedViewId })
              : baseRoute;
            if (finalRoute) {
              return {
                target: "rum",
                label: "Open in Funnels",
                icon: IconProp.Funnel,
                route: finalRoute,
                dropped: [],
              };
            }
          } catch {
            // Unroutable id — fall back to the RUM applications list.
          }
        }

        return {
          target: "rum",
          label: "Open in RUM",
          icon: IconProp.Globe,
          route: RouteUtil.populateRouteParams(
            RouteMap[PageMap.RUM_APPLICATIONS] as Route,
          ),
          dropped: trimmedOrNull(input.serviceName) ? ["serviceIds"] : [],
        };
      }

      default:
        // Unknown/absent detector type: no action rather than a crash.
        return null;
    }
  };
