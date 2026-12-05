import {
  apiKeyFromAuthorizationHeader,
  readApiKeyFromAuthorization,
} from "../Middleware/CompatibleQueryAuthorization";
import CompatibleQueryRateLimit, {
  CompatibleQueryApi,
  CompatibleQueryRateLimitedException,
  CompatibleQueryRefusal,
} from "../Middleware/CompatibleQueryRateLimit";
import UserMiddleware from "../Middleware/UserAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  RequestHandler,
} from "../Utils/Express";
import Response from "../Utils/Response";
import CommonAPI from "./CommonAPI";
import { getMetricReadPermissions } from "../Utils/Telemetry/MetricReadPermissions";
import TelemetryReadAccess from "../Utils/Telemetry/TelemetryReadAccess";
import { TelemetryServiceFilter } from "../Utils/Telemetry/TelemetryReadScope";
import PromQLMetricSeriesSource from "../Utils/PromQL/PromQLMetricSeriesSource";
import {
  PrometheusErrorAnswer,
  PrometheusInstantQueryParameters,
  PrometheusRangeQueryParameters,
  labelNamesOf,
  labelValuesOf,
  listPrometheusSeries,
  prometheusSuccess,
  readMatchSelectors,
  readMetadataLimit,
  readMetadataWindow,
  readPrometheusInstantQuery,
  readPrometheusRangeQuery,
  runPrometheusInstantQuery,
  runPrometheusRangeQuery,
  toPrometheusErrorAnswer,
} from "../Utils/PromQL/PrometheusHttpApi";
import CompatibleQueryAnswerCache, {
  CompatibleQueryAnswerApi,
  CompatibleQueryAnswerKey,
  CompatibleQueryAnswerRoute,
} from "../Utils/Telemetry/CompatibleQueryAnswerCache";
import {
  listPromQLLabelNames,
  listPromQLLabelValues,
  listPromQLMetricMetadata,
} from "../Utils/PromQL/PromQLMetricCatalog";
import Metric from "../../Models/AnalyticsModels/Metric";
import StatusCode from "../../Types/API/StatusCode";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import QueryTimeoutException from "../../Types/Exception/QueryTimeoutException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import PromQLEngine from "../../Utils/PromQL/PromQLEngine";
import { PromQLVectorSelector } from "../../Utils/PromQL/PromQLAst";
import PromQLError, { PromQLErrorType } from "../../Utils/PromQL/PromQLError";
import { PromQLLabels } from "../../Utils/PromQL/PromQLLabels";

/*
 * The Prometheus HTTP API over a project's metrics (issue #6796).
 *
 * Served at /api/prometheus, so Grafana (or any tool with a Prometheus data
 * source) reads OneUptime's metrics with PromQL by pointing at
 * https://<host>/api/prometheus, and the Metrics page's PromQL tab asks the
 * same endpoints. The routes are the ones Prometheus clients call: query,
 * query_range, series, labels, label values and metadata, plus the ones
 * Grafana probes (buildinfo, exemplars, rules, alerts), answered empty where
 * OneUptime keeps nothing of the kind.
 *
 * Who may read: anyone who may read the project's metrics, with exactly the
 * services they may read (TelemetryReadAccess), as on the Metrics explorer.
 * A project API key is accepted in the `ApiKey` header, as everywhere in the
 * API, and also as a bearer token or a basic-auth password, because that is
 * what Prometheus clients know how to send (CompatibleQueryAuthorization).
 * Each project's requests, and the queries they have worked out, are held
 * to a rate (CompatibleQueryRateLimit, issues #7700 and #12690).
 */

// Read here by the tests and the clients' docs, written once for Loki too.
export { readApiKeyFromAuthorization };

export const PROMETHEUS_API_PATH: string = "/prometheus/api/v1";

// What /status/buildinfo answers: a Prometheus 3 API.
export const PROMETHEUS_BUILD_INFO: JSONObject = {
  version: "3.0.0",
  revision: "oneuptime",
  branch: "",
  buildUser: "",
  buildDate: "",
  goVersion: "",
};

// How long evaluating a query may take, after its series are read.
const QUERY_EVALUATION_TIMEOUT_MS: number = 30000;

// A project over its rate: 429, in Prometheus' error envelope, unavailable for now.
const refuseTooMany: CompatibleQueryRefusal = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  message: string;
}): void => {
  Response.sendJsonObjectResponse(
    data.req,
    data.res,
    { status: "error", errorType: "unavailable", error: data.message },
    { statusCode: new StatusCode(429) },
  );
};

/*
 * The metric read access the Metric model declares, so these routes let in
 * exactly who the Metrics explorer lets read metrics.
 */
const metricReadAccess: Array<RequestHandler> = [
  apiKeyFromAuthorizationHeader,
  UserMiddleware.getUserMiddleware,
  UserMiddleware.requireUserAuthentication,
  UserMiddleware.requirePermission({
    permissions: getMetricReadPermissions(),
    wildcard: Permission.ReadAllOperationalResources,
  }),
];

// Then the project's rate: each request is a query too.
const requireMetricReadAccess: Array<RequestHandler> = [
  ...metricReadAccess,
  CompatibleQueryRateLimit.getMiddleware({
    api: CompatibleQueryApi.Prometheus,
    refuse: refuseTooMany,
  }),
];

/*
 * query and query_range: the request is counted here, and a query only
 * when its answer is worked out rather than kept (keptAnswer, #12690).
 */
const requireMetricQueryAccess: Array<RequestHandler> = [
  ...metricReadAccess,
  CompatibleQueryRateLimit.getMiddleware({
    api: CompatibleQueryApi.Prometheus,
    refuse: refuseTooMany,
    countsQueryInRoute: true,
  }),
];

interface PrometheusRequestContext {
  props: DatabaseCommonInteractionProps;
  projectId: ObjectID;
  serviceFilter: TelemetryServiceFilter;
  source: PromQLMetricSeriesSource;
  engine: PromQLEngine;
  params: Record<string, unknown>;
  nowMs: number;
}

// A request's parameters, from the query string and a form or JSON body.
const readParams: (req: ExpressRequest) => Record<string, unknown> = (
  req: ExpressRequest,
): Record<string, unknown> => {
  const body: unknown = req.body;
  const bodyParams: Record<string, unknown> =
    body && typeof body === "object" && !Buffer.isBuffer(body)
      ? (body as Record<string, unknown>)
      : {};

  return { ...(req.query as Record<string, unknown>), ...bodyParams };
};

const answerError: (
  req: ExpressRequest,
  res: ExpressResponse,
  answer: PrometheusErrorAnswer,
) => void = (
  req: ExpressRequest,
  res: ExpressResponse,
  answer: PrometheusErrorAnswer,
): void => {
  Response.sendJsonObjectResponse(req, res, answer.body, {
    statusCode: new StatusCode(answer.statusCode),
  });
};

/*
 * A route's handler, as a promise that settles once it has answered, so a
 * route that wraps one can hand that promise on.
 */
type PrometheusRouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>;

const handle: (
  work: (context: PrometheusRequestContext) => Promise<JSONObject>,
) => PrometheusRouteHandler = (
  work: (context: PrometheusRequestContext) => Promise<JSONObject>,
): PrometheusRouteHandler => {
  return async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      if (!props.tenantId) {
        throw new BadDataException(
          "This request names no project. Use a project API key, or send the project's ID in the ProjectID header.",
        );
      }

      const serviceFilter: TelemetryServiceFilter =
        await TelemetryReadAccess.getServiceFilter({
          modelType: Metric,
          props,
        });
      const source: PromQLMetricSeriesSource = new PromQLMetricSeriesSource({
        projectId: props.tenantId,
        serviceFilter,
      });

      const body: JSONObject = await work({
        props,
        projectId: props.tenantId,
        serviceFilter,
        source,
        engine: new PromQLEngine(source, {
          timeoutMs: QUERY_EVALUATION_TIMEOUT_MS,
        }),
        params: readParams(req),
        nowMs: Date.now(),
      });

      Response.sendJsonObjectResponse(req, res, body);
    } catch (error: unknown) {
      if (error instanceof CompatibleQueryRateLimitedException) {
        return CompatibleQueryRateLimit.answerRefusal({
          req,
          res,
          retryAfterSeconds: error.retryAfterSeconds,
          refuse: refuseTooMany,
        });
      }

      const answer: PrometheusErrorAnswer | undefined =
        toPrometheusErrorAnswer(error);

      if (answer) {
        return answerError(req, res, answer);
      }

      if (error instanceof QueryTimeoutException) {
        return answerError(
          req,
          res,
          toPrometheusErrorAnswer(
            new PromQLError(
              "Reading the metrics took longer than 30 seconds. Shorten the time range or add label matchers.",
              PromQLErrorType.Timeout,
            ),
          )!,
        );
      }

      next(error);
    }
  };
};

const router: ExpressRouter = Express.getRouter();

/*
 * A query's answer, kept for a few seconds for the next caller who asks
 * the same of the same services (CompatibleQueryAnswerCache, #12266). One
 * worked out is a query of the project's minute; one answered from what
 * was kept is not (#12690).
 */
const keptAnswer: (data: {
  context: PrometheusRequestContext;
  route: CompatibleQueryAnswerRoute;
  readKey: () => CompatibleQueryAnswerKey;
  work: () => Promise<JSONObject>;
}) => Promise<JSONObject> = (data: {
  context: PrometheusRequestContext;
  route: CompatibleQueryAnswerRoute;
  readKey: () => CompatibleQueryAnswerKey;
  work: () => Promise<JSONObject>;
}): Promise<JSONObject> => {
  return CompatibleQueryAnswerCache.answer({
    api: CompatibleQueryAnswerApi.Prometheus,
    route: data.route,
    projectId: data.context.projectId,
    serviceFilter: data.context.serviceFilter,
    nowMs: data.context.nowMs,
    readKey: data.readKey,
    work: async (): Promise<JSONObject> => {
      await CompatibleQueryRateLimit.countQuery({
        api: CompatibleQueryApi.Prometheus,
        projectId: data.context.projectId,
      });

      return await data.work();
    },
  });
};

const instantQuery: RequestHandler = handle(
  (context: PrometheusRequestContext): Promise<JSONObject> => {
    return keptAnswer({
      context,
      route: CompatibleQueryAnswerRoute.Query,
      readKey: (): CompatibleQueryAnswerKey => {
        const asked: PrometheusInstantQueryParameters =
          readPrometheusInstantQuery(context.params, context.nowMs);

        return {
          startMs: asked.timeMs,
          endMs: asked.timeMs,
          parameters: { query: asked.query },
        };
      },
      work: (): Promise<JSONObject> => {
        return runPrometheusInstantQuery({
          engine: context.engine,
          params: context.params,
          nowMs: context.nowMs,
        });
      },
    });
  },
);

const rangeQuery: RequestHandler = handle(
  (context: PrometheusRequestContext): Promise<JSONObject> => {
    return keptAnswer({
      context,
      route: CompatibleQueryAnswerRoute.QueryRange,
      readKey: (): CompatibleQueryAnswerKey => {
        const asked: PrometheusRangeQueryParameters = readPrometheusRangeQuery(
          context.params,
        );

        return {
          startMs: asked.startMs,
          endMs: asked.endMs,
          parameters: { query: asked.query, stepMs: asked.stepMs },
        };
      },
      work: (): Promise<JSONObject> => {
        return runPrometheusRangeQuery({
          engine: context.engine,
          params: context.params,
        });
      },
    });
  },
);

// The label sets of the series match[] selects, in the window.
const seriesOf: (
  context: PrometheusRequestContext,
  selectors: Array<PromQLVectorSelector>,
) => Promise<Array<PromQLLabels>> = async (
  context: PrometheusRequestContext,
  selectors: Array<PromQLVectorSelector>,
): Promise<Array<PromQLLabels>> => {
  const window: { startTimeMs: number; endTimeMs: number } = readMetadataWindow(
    context.params,
    context.nowMs,
  );

  return listPrometheusSeries({
    source: context.source,
    selectors,
    startTimeMs: window.startTimeMs,
    endTimeMs: window.endTimeMs,
    limit: readMetadataLimit(context.params),
  });
};

const series: RequestHandler = handle(
  async (context: PrometheusRequestContext): Promise<JSONObject> => {
    const selectors: Array<PromQLVectorSelector> = readMatchSelectors(
      context.params,
    );

    if (selectors.length === 0) {
      throw new PromQLError(
        'Send at least one match[] selector, such as match[]=up{job="api"}.',
      );
    }

    return prometheusSuccess(await seriesOf(context, selectors));
  },
);

const labels: RequestHandler = handle(
  async (context: PrometheusRequestContext): Promise<JSONObject> => {
    const selectors: Array<PromQLVectorSelector> = readMatchSelectors(
      context.params,
    );
    const limit: number = readMetadataLimit(context.params);

    if (selectors.length > 0) {
      return prometheusSuccess(
        labelNamesOf(await seriesOf(context, selectors)).slice(0, limit),
      );
    }

    const names: Array<string> = await listPromQLLabelNames({
      projectId: context.projectId,
      serviceFilter: context.serviceFilter,
    });

    return prometheusSuccess(names.slice(0, limit));
  },
);

const labelValues: (
  label: string,
) => (context: PrometheusRequestContext) => Promise<JSONObject> = (
  label: string,
): ((context: PrometheusRequestContext) => Promise<JSONObject>) => {
  return async (context: PrometheusRequestContext): Promise<JSONObject> => {
    const selectors: Array<PromQLVectorSelector> = readMatchSelectors(
      context.params,
    );
    const limit: number = readMetadataLimit(context.params);

    if (selectors.length > 0) {
      return prometheusSuccess(
        labelValuesOf(await seriesOf(context, selectors), label).slice(
          0,
          limit,
        ),
      );
    }

    const window: { startTimeMs: number; endTimeMs: number } =
      readMetadataWindow(context.params, context.nowMs);
    const values: Array<string> = await listPromQLLabelValues({
      projectId: context.projectId,
      props: context.props,
      serviceFilter: context.serviceFilter,
      label,
      startTimeMs: window.startTimeMs,
      endTimeMs: window.endTimeMs,
    });

    return prometheusSuccess(values.slice(0, limit));
  };
};

const metadata: RequestHandler = handle(
  async (context: PrometheusRequestContext): Promise<JSONObject> => {
    const metric: unknown = context.params["metric"];

    return prometheusSuccess(
      await listPromQLMetricMetadata({
        projectId: context.projectId,
        props: context.props,
        metric: typeof metric === "string" && metric ? metric : undefined,
        limit: readMetadataLimit(context.params),
      }),
    );
  },
);

const answering: (data: JSONObject | Array<never>) => RequestHandler = (
  data: JSONObject | Array<never>,
): RequestHandler => {
  return handle(async (): Promise<JSONObject> => {
    return prometheusSuccess(data);
  });
};

/*
 * Each read over GET and POST, as Prometheus serves them (a long query goes
 * in a form body). Registered one by one, never through router[method]:
 * ProductCustomRoutesGuard reads each POST a file registers.
 */
router.get(
  `${PROMETHEUS_API_PATH}/query`,
  ...requireMetricQueryAccess,
  instantQuery,
);
router.post(
  `${PROMETHEUS_API_PATH}/query`,
  ...requireMetricQueryAccess,
  instantQuery,
);

router.get(
  `${PROMETHEUS_API_PATH}/query_range`,
  ...requireMetricQueryAccess,
  rangeQuery,
);
router.post(
  `${PROMETHEUS_API_PATH}/query_range`,
  ...requireMetricQueryAccess,
  rangeQuery,
);

router.get(`${PROMETHEUS_API_PATH}/series`, ...requireMetricReadAccess, series);
router.post(
  `${PROMETHEUS_API_PATH}/series`,
  ...requireMetricReadAccess,
  series,
);

router.get(`${PROMETHEUS_API_PATH}/labels`, ...requireMetricReadAccess, labels);
router.post(
  `${PROMETHEUS_API_PATH}/labels`,
  ...requireMetricReadAccess,
  labels,
);

const noExemplars: RequestHandler = answering([]);

router.get(
  `${PROMETHEUS_API_PATH}/query_exemplars`,
  ...requireMetricReadAccess,
  noExemplars,
);
router.post(
  `${PROMETHEUS_API_PATH}/query_exemplars`,
  ...requireMetricReadAccess,
  noExemplars,
);

router.get(
  `${PROMETHEUS_API_PATH}/label/:labelName/values`,
  ...requireMetricReadAccess,
  (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    const labelName: string = String(req.params["labelName"] || "");
    return handle(labelValues(labelName))(req, res, next);
  },
);

router.get(
  `${PROMETHEUS_API_PATH}/metadata`,
  ...requireMetricReadAccess,
  metadata,
);

router.get(
  `${PROMETHEUS_API_PATH}/status/buildinfo`,
  ...requireMetricReadAccess,
  answering(PROMETHEUS_BUILD_INFO),
);

// OneUptime alerts with monitors, not Prometheus rules: there are none.
router.get(
  `${PROMETHEUS_API_PATH}/rules`,
  ...requireMetricReadAccess,
  answering({ groups: [] }),
);

router.get(
  `${PROMETHEUS_API_PATH}/alerts`,
  ...requireMetricReadAccess,
  answering({ alerts: [] }),
);

export default router;
