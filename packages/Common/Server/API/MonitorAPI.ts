import UserMiddleware from "../Middleware/UserAuthorization";
import MonitorService, {
  Service as MonitorServiceType,
} from "../Services/MonitorService";
import MonitorStatusTimelineService from "../Services/MonitorStatusTimelineService";
import ActiveMonitorLimit from "../Utils/Billing/ActiveMonitorLimit";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorStatusTimeline from "../../Models/DatabaseModels/MonitorStatusTimeline";
import OneUptimeDate from "../../Types/Date";
import ActiveMonitorLimitUtil, {
  ActiveMonitorLimitStatus,
} from "../../Types/Monitor/ActiveMonitorLimit";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import { MonitorUptimeSummary } from "../../Types/Monitor/MonitorUptimeSummary";
import ObjectID from "../../Types/ObjectID";
import MonitorUptimeSummaryUtil from "../../Utils/Monitor/MonitorUptimeSummaryUtil";
import CloudResource from "../../Models/DatabaseModels/CloudResource";
import { CloudEndpointSuggestion } from "../../Types/Cloud/CloudEndpointMatch";
import { JSONObject } from "../../Types/JSON";
import CloudEndpointSuggestions from "../Utils/CloudConnection/CloudEndpointSuggestions";
import MonitorLatestArrivals from "../Utils/Monitor/MonitorLatestArrivals";
import MonitorListTelemetryQuery from "../Utils/Monitor/MonitorListTelemetryQuery";
import MonitorRecommendationCoverageQuery from "../Utils/Monitor/MonitorRecommendationCoverageQuery";
import KubernetesWarningEventsMonitorsQuery, {
  KubernetesWarningEventsMonitor,
} from "../Utils/Monitor/KubernetesWarningEventsMonitorsQuery";
import {
  KUBERNETES_WARNING_EVENTS_MONITORS_PATH,
  KubernetesWarningEventsMonitorJSON,
  KubernetesWarningEventsMonitorsAnswerJSON,
  KubernetesWarningEventsMonitorsRequest,
  readKubernetesWarningEventsMonitorsRequest,
} from "../../Types/Monitor/KubernetesWarningEventsMonitors";
import HostServiceMonitorsQuery from "../Utils/Monitor/HostServiceMonitorsQuery";
import {
  HOST_SERVICE_MONITORS_PATH,
  HostServiceMonitorMatchJSON,
  HostServiceMonitorSubject,
  HostServiceMonitorsAnswerJSON,
  readHostServiceMonitorsRequest,
} from "../../Types/Monitor/HostServiceMonitors";
import { HostServiceMonitorMatch } from "../../Utils/Monitor/HostServiceMonitorMatch";
import MonitorProbe from "../../Models/DatabaseModels/MonitorProbe";
import {
  MONITOR_LIST_TELEMETRY_PATH,
  MonitorRowTelemetry,
} from "../../Types/Monitor/MonitorListTelemetry";
import MonitorListTelemetryUtil from "../../Utils/Monitor/MonitorListTelemetryUtil";
import {
  MONITOR_RECOMMENDATION_COVERAGE_PATH,
  MonitorRecommendationCoverageAnswerJSON,
  MonitorRecommendationCoverageQuestion,
  readCoverageQuestions,
} from "../../Types/Monitor/Recommendation/MonitorRecommendationCoverageQuestions";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";
import ImportQueryConversion, {
  ImportQueryConversionRequest,
  ImportQueryConversionResult,
  readImportQueryConversionRequest,
} from "../Utils/AI/ObservabilityImport/ImportQueryConversion";
import Alert from "../../Models/DatabaseModels/Alert";
import Incident from "../../Models/DatabaseModels/Incident";
import MonitorSeriesOpenRecordsQuery from "../Utils/Monitor/MonitorSeriesOpenRecordsQuery";
import {
  MONITOR_SERIES_OPEN_RECORDS_PATH,
  MonitorSeriesOpenRecordsAnswerJSON,
  MonitorSeriesOpenRecordsRequest,
  readMonitorSeriesOpenRecordsRequest,
} from "../../Types/Monitor/MonitorSeriesOpenRecords";

/*
 * Where Import Alerts asks OneUptime AI to convert one query of an alert
 * rule it previews (issue #7697).
 */
export const MONITOR_IMPORT_CONVERT_QUERY_PATH: string =
  "/import/convert-query-with-ai";

export default class MonitorAPI extends BaseAPI<Monitor, MonitorServiceType> {
  public constructor() {
    super(Monitor, MonitorService);

    /*
     * POST /monitor/import/convert-query-with-ai
     *
     * One query of a Prometheus, Grafana or Datadog alert rule being
     * imported that no rule converted, converted by OneUptime AI when the
     * person asks (ImportQueryConversion): PromQL that returns numbers per
     * series, checked as the preview checks one, for the person to read
     * and use. Nothing is created here; each monitor is created through
     * its own create, afterwards.
     *
     * Asking takes the permission to create monitors - it is the import's
     * create - and AI on for the project. Only the query is sent, from the
     * person's own file.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${MONITOR_IMPORT_CONVERT_QUERY_PATH}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.Monitors),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanCreateTable({
            modelType: Monitor,
            props,
            errorMessage:
              "Converting a query with OneUptime AI takes a role that can create monitors.",
          });

          const request: ImportQueryConversionRequest =
            readImportQueryConversionRequest(req.body);

          const result: ImportQueryConversionResult =
            await ImportQueryConversion.convert({
              projectId,
              userId: props.userId,
              language: request.language,
              query: request.query,
              variableNames: [],
              isForMonitor: true,
            });

          return Response.sendJsonObjectResponse(req, res, {
            promQL: result.promQL,
            explanation: result.explanation,
          });
        } catch (error) {
          next(error);
        }
      },
    );

    /*
     * POST /monitor/recommendation-coverage
     *
     * Which of the project's monitors covers each recommended monitor a
     * page asks about (#11074): its fingerprints in, a monitor id out for
     * each covered one (MonitorRecommendationCoverageQuery). A page read
     * the first 10,000 monitors of each type, every step of each, and
     * compared them in the browser, so a monitor past them was never seen
     * to cover anything.
     *
     * For a member of the project who may read its monitors; only the
     * monitors they may read are weighed, as their list was.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${MONITOR_RECOMMENDATION_COVERAGE_PATH}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: Monitor,
            props,
            errorMessage:
              "You do not have permission to read this project's monitors.",
          });

          const questions: Array<MonitorRecommendationCoverageQuestion> =
            readCoverageQuestions(req.body);

          const covered: Map<string, ObjectID> =
            await MonitorRecommendationCoverageQuery.findCoveringMonitors({
              projectId,
              props,
              questions,
            });

          const answer: MonitorRecommendationCoverageAnswerJSON = {
            covered: {},
          };

          for (const [key, monitorId] of covered) {
            answer.covered[key] = monitorId.toString();
          }

          // A monitor made or deleted a moment later changes the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer as unknown as JSONObject,
          );
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * POST /monitor/kubernetes-warning-events-monitors
     *
     * The Logs monitors that raise alerts on a cluster's Warning events, by
     * name (#12433): the cluster's k8s.cluster.name in, each monitor's id
     * and name out (KubernetesWarningEventsMonitorsQuery). A cluster's
     * Events page read every Logs monitor of the project, with all of its
     * steps, to find them.
     *
     * For a member of the project who may read its monitors; only the
     * monitors they may read are weighed, as their list was.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${KUBERNETES_WARNING_EVENTS_MONITORS_PATH}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: Monitor,
            props,
            errorMessage:
              "You do not have permission to read this project's monitors.",
          });

          const request: KubernetesWarningEventsMonitorsRequest =
            readKubernetesWarningEventsMonitorsRequest(req.body);

          const monitors: Array<KubernetesWarningEventsMonitor> =
            await KubernetesWarningEventsMonitorsQuery.findMonitors({
              projectId,
              props,
              clusterIdentifier: request.clusterIdentifier,
            });

          const answer: KubernetesWarningEventsMonitorsAnswerJSON = {
            monitors: monitors.map(
              (
                monitor: KubernetesWarningEventsMonitor,
              ): KubernetesWarningEventsMonitorJSON => {
                return { _id: monitor.id.toString(), name: monitor.name };
              },
            ),
          };

          // A monitor made, changed or deleted a moment later changes the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer as unknown as JSONObject,
          );
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * POST /monitor/host-service-monitors
     *
     * The monitors that watch a service on a host, by name (#12433): the
     * service and its host in, each monitor that watches it out - what its
     * page links and shows the status of, without its steps - with whether
     * it names the service and what the page cannot check
     * (HostServiceMonitorsQuery). A Windows service's or a systemd unit's
     * page read every Host and Metrics monitor of the project, with all of
     * its steps, to find them.
     *
     * For a member of the project who may read its monitors; only the
     * monitors they may read are weighed, as their list was.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${HOST_SERVICE_MONITORS_PATH}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: Monitor,
            props,
            errorMessage:
              "You do not have permission to read this project's monitors.",
          });

          const subject: HostServiceMonitorSubject =
            readHostServiceMonitorsRequest(req.body);

          const matches: Array<HostServiceMonitorMatch> =
            await HostServiceMonitorsQuery.findMonitors({
              projectId,
              props,
              subject,
            });

          const answer: HostServiceMonitorsAnswerJSON = {
            matches: matches.map(
              (match: HostServiceMonitorMatch): HostServiceMonitorMatchJSON => {
                const monitor: JSONObject = BaseModel.toJSON(
                  match.monitor,
                  Monitor,
                );

                // The steps were read to match; the page needs none of them.
                delete monitor["monitorSteps"];

                return {
                  monitor: monitor,
                  isForThisService: match.isForThisService,
                  ...(match.doubt
                    ? {
                        doubt: {
                          uncertainLabels: match.doubt.uncertainLabels,
                        },
                      }
                    : {}),
                };
              },
            ),
          };

          // A monitor made, changed or deleted a moment later changes the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer as unknown as JSONObject,
          );
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * POST /monitor/series-open-records
     *
     * The open incidents or alerts of the series a grouped monitor's Series
     * card lists (#12680): the monitor, the kind and the series'
     * fingerprints in, each open record out with the listed series it is
     * open for (MonitorSeriesOpenRecordsQuery) - its own, or those of them
     * a record standing for many holds (MonitorSeriesRollup). The card read
     * the records by their own series alone, so a series that such a record
     * stood for showed none.
     *
     * For a member of the project who may read that kind, or a server
     * admin, as the card's list read was. The records are read with the
     * caller's own props: only those they may read are answered.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${MONITOR_SERIES_OPEN_RECORDS_PATH}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            props.isMasterAdmin && props.tenantId
              ? props.tenantId
              : CommonAPI.assertAuthenticatedProjectMember(props);

          const request: MonitorSeriesOpenRecordsRequest =
            readMonitorSeriesOpenRecordsRequest(req.body);

          CommonAPI.assertCanReadTable({
            modelType: request.kind === "Incident" ? Incident : Alert,
            props,
            errorMessage:
              request.kind === "Incident"
                ? "You do not have permission to read this project's incidents."
                : "You do not have permission to read this project's alerts.",
          });

          const answer: MonitorSeriesOpenRecordsAnswerJSON = {
            records: await MonitorSeriesOpenRecordsQuery.findOpenRecords({
              projectId,
              props,
              request,
            }),
          };

          // A record opened or resolved a moment later changes the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer as unknown as JSONObject,
          );
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * POST /monitor/list-telemetry
     *
     * The monitor list's "Last checked" and "Response time" for a page of
     * its probe-based monitors (#12427): their ids in, each one's two values
     * out (MonitorListTelemetryQuery). The list read every probe row of the
     * page whole, with each step's response headers and body, to use two
     * fields of each step.
     *
     * For a member of the project who may read its monitor probes, or a
     * server admin, as the list's read was. The rows are read with the
     * caller's own props, so a monitor whose probes the caller cannot see
     * gets nothing back.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${MONITOR_LIST_TELEMETRY_PATH}`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            props.isMasterAdmin && props.tenantId
              ? props.tenantId
              : CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanReadTable({
            modelType: MonitorProbe,
            props,
            errorMessage:
              "You do not have permission to read this project's monitor probes.",
          });

          const monitorIds: Array<ObjectID> =
            MonitorListTelemetryUtil.readRequest(req.body);

          const telemetry: Map<string, MonitorRowTelemetry> =
            await MonitorListTelemetryQuery.getTelemetry({
              projectId,
              monitorIds,
              props,
            });

          // The next check changes the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            MonitorListTelemetryUtil.toJSON(telemetry) as unknown as JSONObject,
          );
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * GET /monitor/active-monitor-limit
     *
     * The project's limit on active monitors and, when it has one, how many
     * it has (ActiveMonitorLimit.getStatus), for the dashboard to say so on
     * the monitor list and the Create Monitor page before anyone fills in a
     * form the server would refuse. A project with no limit is answered
     * without counting anything.
     *
     * For a member of the project who may read its monitors. The count is
     * of every active monitor in the project, as the refusal of a create
     * says it: one number, which tells nothing of the monitors themselves.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/active-monitor-limit`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(databaseProps);

          CommonAPI.assertCanReadTable({
            modelType: Monitor,
            props: databaseProps,
            errorMessage:
              "You do not have permission to read this project's monitors.",
          });

          const status: ActiveMonitorLimitStatus =
            await ActiveMonitorLimit.getStatus(projectId);

          // A monitor made or deleted a moment later changes the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            ActiveMonitorLimitUtil.toJSON(status),
          );
        } catch (e) {
          next(e);
        }
      },
    );

    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/refresh-status/:monitorId`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          /*
           * getUserMiddleware lets unauthenticated requests through as
           * "public", and refreshMonitorCurrentStatus reads and writes the
           * monitor as root. Require an authenticated member of the
           * monitor's own project — the caller-supplied tenant says nothing
           * about which project the monitor id in the path belongs to.
           */
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(databaseProps);

          const monitorId: ObjectID = new ObjectID(
            req.params["monitorId"] as string,
          );

          const monitor: Monitor | null = await MonitorService.findOneById({
            id: monitorId,
            select: {
              projectId: true,
            },
            props: {
              isRoot: true,
            },
          });

          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: monitor?.projectId,
            projectId: projectId,
          });

          await MonitorService.refreshMonitorCurrentStatus(monitorId);
          return Response.sendEmptySuccessResponse(req, res);
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * GET /monitor/uptime-summary/:monitorId?timezone=<IANA zone>
     *
     * The monitor overview's uptime bars and rolling windows, as a server
     * aggregate (see Types/Monitor/MonitorUptimeSummary.ts for why the page
     * no longer adds up raw timeline rows itself).
     *
     * The aggregate runs as root, so this route has to make every check the
     * CRUD read of MonitorStatusTimeline would have made, and in an order
     * that reads nothing before the caller has passed the checks that come
     * before it:
     *
     * 1. an authenticated member of the project named in the tenant header;
     * 2. a well-formed monitor id and time zone;
     * 3. an Allow grant to read timelines and no team BLOCK on it. A caller
     *    who can read monitors but not their history stops here;
     * 4. the monitor read with the CALLER's props, so the table, label and
     *    owned-scope rules on Monitor apply. A monitor the caller cannot see
     *    and one that does not exist give the same refusal;
     * 5. a timeline read with the caller's props, because MonitorStatusTimeline
     *    carries its own owned scope. When that read is empty, a root read
     *    tells "the caller's scope hides the rows" apart from "there are no
     *    rows yet". The first is refused; the second is answered with empty
     *    coverage.
     *
     * Step 5 does tell a caller who can read the monitor, but not its
     * history, whether any history exists. That is the one bit it gives
     * away, and it is harmless: every monitor gets its first timeline row
     * when it is created, so the answer is "yes" for nearly every monitor
     * the caller can already see.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/uptime-summary/:monitorId`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(databaseProps);

          ObjectID.validateUUID(req.params["monitorId"] as string);

          const monitorId: ObjectID = new ObjectID(
            req.params["monitorId"] as string,
          );

          const timezone: string = MonitorUptimeSummaryUtil.parseTimezone(
            req.query["timezone"],
          );

          CommonAPI.assertCanReadTable({
            modelType: MonitorStatusTimeline,
            props: databaseProps,
            errorMessage:
              "You do not have permission to read this monitor's status history.",
          });

          const monitor: Monitor | null = await MonitorService.findOneById({
            id: monitorId,
            select: {
              _id: true,
              projectId: true,
            },
            props: databaseProps,
          });

          // A null monitor is refused with the same message as a foreign one.
          CommonAPI.assertResourceBelongsToProject({
            resourceProjectId: monitor?.projectId,
            projectId: projectId,
          });

          const visibleRow: MonitorStatusTimeline | null =
            await MonitorStatusTimelineService.findOneBy({
              query: {
                monitorId: monitorId,
                projectId: projectId,
              },
              select: {
                _id: true,
              },
              props: databaseProps,
            });

          if (!visibleRow) {
            const anyRow: MonitorStatusTimeline | null =
              await MonitorStatusTimelineService.findOneBy({
                query: {
                  monitorId: monitorId,
                  projectId: projectId,
                },
                select: {
                  _id: true,
                },
                props: {
                  isRoot: true,
                },
              });

            if (anyRow) {
              throw new NotAuthorizedException(
                "You are not authorized to access this project's data.",
              );
            }
          }

          const summary: MonitorUptimeSummary =
            await MonitorStatusTimelineService.getMonitorUptimeSummary({
              monitorId: monitorId,
              projectId: projectId,
              timezone: timezone,
              now: OneUptimeDate.getCurrentDate(),
            });

          /*
           * The page takes its clock offset from this response's
           * generatedAt, so a copy replayed from a cache (the dashboard's
           * service worker, a proxy) would skew it. Never store it.
           */
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            MonitorUptimeSummaryUtil.toJSON(summary),
          );
        } catch (e) {
          next(e);
        }
      },
    );

    /*
     * GET /monitor/cloud-resource-suggestions/:monitorId
     *
     * The cloud resources the monitor seems to check - those whose
     * endpoints its host, or a name the host's DNS leads to, matches
     * (CloudEndpointSuggestions) - that it is not linked to yet, for its
     * Linked Resources card to offer.
     *
     * For an authenticated member of the project who may read monitors and
     * cloud resources. The monitor and the resources are read with the
     * caller's own props, so their table, label and owned-scope rules
     * apply; a monitor the caller cannot see suggests nothing. No DNS answer
     * is returned, only the caller's resources that match one.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/cloud-resource-suggestions/:monitorId`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const databaseProps: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(databaseProps);

          ObjectID.validateUUID(req.params["monitorId"] as string);

          CommonAPI.assertCanReadTable({
            modelType: Monitor,
            props: databaseProps,
            errorMessage:
              "You do not have permission to read this project's monitors.",
          });

          CommonAPI.assertCanReadTable({
            modelType: CloudResource,
            props: databaseProps,
            errorMessage:
              "You do not have permission to read this project's cloud resources.",
          });

          const suggestions: Array<CloudEndpointSuggestion> =
            await CloudEndpointSuggestions.forMonitor({
              monitorId: new ObjectID(req.params["monitorId"] as string),
              projectId: projectId,
              props: databaseProps,
            });

          // A listing a moment later can change the answer.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            suggestions: suggestions as unknown as Array<JSONObject>,
          });
        } catch (e) {
          next(e);
        }
      },
    );
  }

  /*
   * A monitor read through the API - its page, a list, the REST API - shows
   * its latest heartbeat: a server report's or an incoming request's
   * arrival kept in Redis, over the row's when it is newer, since the row
   * is written only every so often (MonitorLatestArrivals, issue #8123). One
   * Redis round trip per kind, no Postgres statement, and the row's values
   * where Redis cannot be reached.
   */
  protected override async onBeforeSendRecords(
    records: Array<BaseModel>,
  ): Promise<void> {
    await MonitorLatestArrivals.putOverRows(records as Array<Monitor>);
  }
}
