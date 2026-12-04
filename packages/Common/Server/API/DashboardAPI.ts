import UserMiddleware from "../Middleware/UserAuthorization";
import PublicDashboardRateLimit, {
  PublicDashboardRateLimitBucket,
} from "../Middleware/PublicDashboardRateLimit";
import DashboardService, {
  Service as DashboardServiceType,
} from "../Services/DashboardService";
import DashboardDomainService from "../Services/DashboardDomainService";
import CookieUtil from "../Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import DashboardReadCache, {
  CachedDashboardImage,
} from "../Utils/Dashboard/DashboardReadCache";
import File from "../../Models/DatabaseModels/File";
import BaseAPI from "./BaseAPI";
import BadDataException from "../../Types/Exception/BadDataException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import ObjectID from "../../Types/ObjectID";
import Dashboard from "../../Models/DatabaseModels/Dashboard";
import DashboardDomain from "../../Models/DatabaseModels/DashboardDomain";
import { DASHBOARD_MASTER_PASSWORD_INVALID_MESSAGE } from "../../Types/Dashboard/MasterPassword";
import { isPublicDashboardImagesByRouteRequest } from "../../Types/Dashboard/PublicDashboardImages";
import Select from "../Types/Database/Select";
import {
  DashboardAccessState,
  isDashboardLockedWithoutPassword,
  isDashboardMasterPasswordRequired,
} from "../../Types/Dashboard/DashboardAccess";
import {
  PUBLIC_DASHBOARD_ACCESS_SELECT,
  PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION,
  PUBLIC_DASHBOARD_DEFAULT_TITLE,
  PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE,
  PublicDashboardAccess,
  PublicDashboardAccessResult,
} from "../Utils/Dashboard/PublicDashboardAccess";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import ForbiddenException from "../../Types/Exception/ForbiddenException";
import JSONFunctions from "../../Types/JSONFunctions";
import DashboardViewConfig from "../../Types/Dashboard/DashboardViewConfig";
import {
  DASHBOARD_THEME_COLUMN,
  parseDashboardTheme,
} from "../../Types/Dashboard/DashboardTheme";
import PublicDashboardViewConfig from "../Utils/Dashboard/PublicDashboardViewConfig";
import PublicDashboardMetricServices from "../Utils/Dashboard/PublicDashboardMetricServices";
import TelemetryAttributeService from "../Services/TelemetryAttributeService";
import PublicDashboardResourceScopes from "../Utils/Dashboard/PublicDashboardResourceScopes";
import { DashboardResourceScope } from "../../Types/Dashboard/DashboardResourceScope";
import TelemetryType from "../../Types/Telemetry/TelemetryType";
import { JSONArray, JSONObject } from "../../Types/JSON";
import AggregateBy from "../Types/AnalyticsDatabase/AggregateBy";
import AggregatedResult from "../../Types/BaseDatabase/AggregatedResult";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import Metric from "../../Models/AnalyticsModels/Metric";
import MetricType from "../../Models/DatabaseModels/MetricType";
import MetricService from "../Services/MetricService";
import MetricTypeService from "../Services/MetricTypeService";
import PositiveNumber from "../../Types/PositiveNumber";
import BaseModel, {
  DatabaseBaseModelType,
} from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AnalyticsDataModel, {
  AnalyticsBaseModelType,
} from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Incident from "../../Models/DatabaseModels/Incident";
import Alert from "../../Models/DatabaseModels/Alert";
import Monitor from "../../Models/DatabaseModels/Monitor";
import Host from "../../Models/DatabaseModels/Host";
import KubernetesResource from "../../Models/DatabaseModels/KubernetesResource";
import DockerHost from "../../Models/DatabaseModels/DockerHost";
import DockerResource from "../../Models/DatabaseModels/DockerResource";
import PodmanHost from "../../Models/DatabaseModels/PodmanHost";
import PodmanResource from "../../Models/DatabaseModels/PodmanResource";
import ProxmoxResource from "../../Models/DatabaseModels/ProxmoxResource";
import VMwareResource from "../../Models/DatabaseModels/VMwareResource";
import XcpNgResource from "../../Models/DatabaseModels/XcpNgResource";
import CephResource from "../../Models/DatabaseModels/CephResource";
import StorageArrayResource from "../../Models/DatabaseModels/StorageArrayResource";
import DockerSwarmResource from "../../Models/DatabaseModels/DockerSwarmResource";
import NetworkSite from "../../Models/DatabaseModels/NetworkSite";
import ServiceLevelObjective from "../../Models/DatabaseModels/ServiceLevelObjective";
import Span from "../../Models/AnalyticsModels/Span";
import Log from "../../Models/AnalyticsModels/Log";
import SloHistory from "../../Models/AnalyticsModels/SloHistory";
import IncidentService from "../Services/IncidentService";
import AlertService from "../Services/AlertService";
import IncidentStateService from "../Services/IncidentStateService";
import AlertStateService from "../Services/AlertStateService";
import Includes from "../../Types/BaseDatabase/Includes";
import MonitorService from "../Services/MonitorService";
import HostService from "../Services/HostService";
import KubernetesResourceService from "../Services/KubernetesResourceService";
import DockerHostService from "../Services/DockerHostService";
import DockerResourceService from "../Services/DockerResourceService";
import PodmanHostService from "../Services/PodmanHostService";
import PodmanResourceService from "../Services/PodmanResourceService";
import ProxmoxResourceService from "../Services/ProxmoxResourceService";
import VMwareResourceService from "../Services/VMwareResourceService";
import XcpNgResourceService from "../Services/XcpNgResourceService";
import CephResourceService from "../Services/CephResourceService";
import StorageArrayResourceService from "../Services/StorageArrayResourceService";
import DockerSwarmResourceService from "../Services/DockerSwarmResourceService";
import NetworkSiteService from "../Services/NetworkSiteService";
import ServiceLevelObjectiveService from "../Services/ServiceLevelObjectiveService";
import SpanService from "../Services/SpanService";
import LogService from "../Services/LogService";
import SloHistoryService from "../Services/SloHistoryService";
import DashboardComponentType, {
  isMetricComponentType,
} from "../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardVariable, {
  DashboardVariableType,
} from "../../Types/Dashboard/DashboardVariable";
import PublicDashboardResourceListPolicy, {
  PublicDashboardResolvedStateFilter,
  PublicDashboardResourceListPolicyResult,
} from "../Utils/Dashboard/PublicDashboardResourceListPolicy";
import PublicDashboardSloHistoryPolicy, {
  PublicDashboardSloHistoryPolicyResult,
} from "../Utils/Dashboard/PublicDashboardSloHistoryPolicy";
import {
  PublicDashboardSloWidgetTarget,
  PublicDashboardSloWidgetTargetKind,
} from "../Utils/Dashboard/PublicDashboardSloWidget";
import { SLO_WIDGET_NAME_MATCH_LIMIT } from "../../Utils/Dashboard/SloWidgetSource";
import AggregationType from "../../Types/BaseDatabase/AggregationType";
import InBetween from "../../Types/BaseDatabase/InBetween";
import { applyIncidentSelfPrivacyFilter } from "../Utils/Incident/IncidentPrivacyFilter";
import { applyAlertSelfPrivacyFilter } from "../Utils/Alert/AlertPrivacyFilter";
import { STORAGE_ARRAY_HARDWARE_WIDGET_KINDS } from "../../Utils/Dashboard/Components/DashboardStorageArrayResourceListShared";
import { DASHBOARD_WIDGET_SORT_REQUEST_FIELD } from "../../Types/Dashboard/DashboardWidgetSort";
import {
  DashboardWidgetListReadStep,
  getDashboardWidgetListReadSteps,
  readDashboardWidgetListInSteps,
} from "../../Utils/Dashboard/DashboardWidgetSorts";
import FileOwnership from "../Utils/File/FileOwnership";
import CommonAPI from "./CommonAPI";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ImportQueryConversion, {
  ImportQueryConversionRequest,
  ImportQueryConversionResult,
  readImportQueryConversionRequest,
} from "../Utils/AI/ObservabilityImport/ImportQueryConversion";
import PublicDashboardPromQLPolicy, {
  PublicDashboardPromQLPlan,
} from "../Utils/Dashboard/PublicDashboardPromQLPolicy";
import {
  ProjectMetricsQueryAnswer,
  runPromQLOverProjectMetrics,
} from "../Utils/PromQL/PromQLDataSourceQuery";
import { PUBLIC_DASHBOARD_PROMQL_QUERY_PATH } from "../../Types/Dashboard/PublicDashboardPromQL";

/*
 * Where Import from Grafana or Datadog asks OneUptime AI to convert one
 * query of the dashboard it previews (issue #7697).
 */
export const DASHBOARD_IMPORT_CONVERT_QUERY_PATH: string =
  "/import/convert-query-with-ai";

/*
 * How a public dashboard's logos and favicon are read: their bytes and type,
 * and the project each was uploaded in - a dashboard shows only files of its
 * own project (FileOwnership.keepProjectFile).
 */
const SERVED_IMAGE_SELECT: {
  file: true;
  fileType: true;
  projectId: true;
} = {
  file: true,
  fileType: true,
  projectId: true,
};

/*
 * How the metadata and the view config read the dashboard's images when
 * the app asks for them by their routes (#12479): whose each is - its id
 * and its project - and never its bytes. The app loads each image from its
 * own route (serveDashboardImage), which reads the bytes and keeps them in
 * memory with their ETag.
 */
const SERVED_IMAGE_OWNERSHIP_SELECT: {
  _id: true;
  projectId: true;
} = {
  _id: true,
  projectId: true,
};

/*
 * Registry of the non-metric widgets a public dashboard may render.
 *
 * - `widgets` lists the dashboard widgets that render this resource, mapped
 *   to the `kind` each one shows (the kinds, for a widget that lists several;
 *   null when the model is not partitioned by kind). The dashboard must
 *   actually contain one of these widgets before the endpoint will serve the
 *   resource at all, and the query is pinned to the kinds those widgets
 *   render. Adding a widget to a public dashboard is therefore the owner's
 *   explicit — and only — opt-in to exposing this data.
 * Query, select, sort and pagination policy are rebuilt from the exact widget,
 * as the public page draws it, by PublicDashboardResourceListPolicy. Client
 * copies of those fields are never authoritative on this unauthenticated
 * route.
 */
interface PublicDashboardResourceConfig {
  modelType: { new (): BaseModel | AnalyticsDataModel };
  service: {
    findBy: (findBy: any) => Promise<Array<BaseModel | AnalyticsDataModel>>;
  };
  widgets: Partial<
    Record<DashboardComponentType, string | ReadonlyArray<string> | null>
  >;
}

/*
 * Named rather than inlined below: the SLO history route selects its widget
 * through the same registry entry as the resource-list route, so both must
 * agree on which stored widgets count as "an SLO widget on this dashboard".
 */
const PUBLIC_DASHBOARD_SLO_RESOURCE: PublicDashboardResourceConfig = {
  modelType: ServiceLevelObjective,
  service: ServiceLevelObjectiveService,
  widgets: {
    [DashboardComponentType.Slo]: null,
  },
};

const PUBLIC_DASHBOARD_RESOURCES: Record<
  string,
  PublicDashboardResourceConfig
> = {
  incident: {
    modelType: Incident,
    service: IncidentService,
    widgets: {
      [DashboardComponentType.IncidentList]: null,
    },
  },
  alert: {
    modelType: Alert,
    service: AlertService,
    widgets: {
      [DashboardComponentType.AlertList]: null,
    },
  },
  monitor: {
    modelType: Monitor,
    service: MonitorService,
    widgets: {
      [DashboardComponentType.MonitorList]: null,
    },
  },
  "network-site": {
    modelType: NetworkSite,
    service: NetworkSiteService,
    widgets: {
      [DashboardComponentType.NetworkMap]: null,
    },
  },
  host: {
    modelType: Host,
    service: HostService,
    widgets: {
      [DashboardComponentType.HostList]: null,
    },
  },
  "kubernetes-resource": {
    modelType: KubernetesResource,
    service: KubernetesResourceService,
    widgets: {
      [DashboardComponentType.KubernetesPodList]: "Pod",
      [DashboardComponentType.KubernetesNodeList]: "Node",
      [DashboardComponentType.KubernetesNamespaceList]: "Namespace",
      [DashboardComponentType.KubernetesDeploymentList]: "Deployment",
      [DashboardComponentType.KubernetesStatefulSetList]: "StatefulSet",
      [DashboardComponentType.KubernetesDaemonSetList]: "DaemonSet",
      [DashboardComponentType.KubernetesJobList]: "Job",
      [DashboardComponentType.KubernetesCronJobList]: "CronJob",
    },
  },
  "docker-host": {
    modelType: DockerHost,
    service: DockerHostService,
    widgets: {
      [DashboardComponentType.DockerHostList]: null,
    },
  },
  "docker-container": {
    modelType: DockerResource,
    service: DockerResourceService,
    widgets: {
      [DashboardComponentType.DockerContainerList]: "Container",
    },
  },
  "docker-image": {
    modelType: DockerResource,
    service: DockerResourceService,
    widgets: {
      [DashboardComponentType.DockerImageList]: "Image",
    },
  },
  "docker-network": {
    modelType: DockerResource,
    service: DockerResourceService,
    widgets: {
      [DashboardComponentType.DockerNetworkList]: "Network",
    },
  },
  "docker-volume": {
    modelType: DockerResource,
    service: DockerResourceService,
    widgets: {
      [DashboardComponentType.DockerVolumeList]: "Volume",
    },
  },
  "podman-host": {
    modelType: PodmanHost,
    service: PodmanHostService,
    widgets: {
      [DashboardComponentType.PodmanHostList]: null,
    },
  },
  "podman-container": {
    modelType: PodmanResource,
    service: PodmanResourceService,
    widgets: {
      [DashboardComponentType.PodmanContainerList]: "Container",
    },
  },
  "podman-image": {
    modelType: PodmanResource,
    service: PodmanResourceService,
    widgets: {
      [DashboardComponentType.PodmanImageList]: "Image",
    },
  },
  "podman-network": {
    modelType: PodmanResource,
    service: PodmanResourceService,
    widgets: {
      [DashboardComponentType.PodmanNetworkList]: "Network",
    },
  },
  "podman-volume": {
    modelType: PodmanResource,
    service: PodmanResourceService,
    widgets: {
      [DashboardComponentType.PodmanVolumeList]: "Volume",
    },
  },
  "proxmox-resource": {
    modelType: ProxmoxResource,
    service: ProxmoxResourceService,
    widgets: {
      [DashboardComponentType.ProxmoxNodeList]: "Node",
      [DashboardComponentType.ProxmoxGuestList]: "Guest",
    },
  },
  "vmware-resource": {
    modelType: VMwareResource,
    service: VMwareResourceService,
    widgets: {
      [DashboardComponentType.VMwareHostList]: "Host",
      [DashboardComponentType.VMwareVirtualMachineList]: "VirtualMachine",
    },
  },
  "xcp-ng-resource": {
    modelType: XcpNgResource,
    service: XcpNgResourceService,
    widgets: {
      [DashboardComponentType.XcpNgHostList]: "Host",
      [DashboardComponentType.XcpNgVmList]: "VM",
    },
  },
  "ceph-resource": {
    modelType: CephResource,
    service: CephResourceService,
    widgets: {
      [DashboardComponentType.CephOsdList]: "Osd",
      [DashboardComponentType.CephPoolList]: "Pool",
    },
  },
  "storage-array-resource": {
    modelType: StorageArrayResource,
    service: StorageArrayResourceService,
    widgets: {
      [DashboardComponentType.StorageArrayVolumeList]: "Volume",
      [DashboardComponentType.StorageArrayHardwareList]:
        STORAGE_ARRAY_HARDWARE_WIDGET_KINDS,
    },
  },
  "docker-swarm-resource": {
    modelType: DockerSwarmResource,
    service: DockerSwarmResourceService,
    widgets: {
      [DashboardComponentType.DockerSwarmNodeList]: "Node",
      [DashboardComponentType.DockerSwarmServiceList]: "Service",
    },
  },
  span: {
    modelType: Span,
    service: SpanService,
    widgets: {
      [DashboardComponentType.TraceList]: null,
    },
  },
  log: {
    modelType: Log,
    service: LogService,
    widgets: {
      [DashboardComponentType.LogStream]: null,
    },
  },
  slo: PUBLIC_DASHBOARD_SLO_RESOURCE,
  /*
   * The SLO List widget reads the same model but is its own resource type,
   * deliberately NOT a widget of PUBLIC_DASHBOARD_SLO_RESOURCE: the SLO
   * history route selects its widget through that entry, and a list widget
   * there would make "the only SLO widget on this dashboard" ambiguous for a
   * route that can never serve a list.
   */
  "slo-list": {
    modelType: ServiceLevelObjective,
    service: ServiceLevelObjectiveService,
    widgets: {
      [DashboardComponentType.SloList]: null,
    },
  },
};

/*
 * What a public dashboard's page reads metrics with (issue #6297), read
 * from the config it draws (PublicDashboardViewConfig.getDrawnConfig), so
 * the public metric routes allow exactly what the page can ask for.
 */
interface PublicDashboardMetricSources {
  /*
   * The settings (`arguments`) of every widget the page draws that charts
   * metrics - a chart, value, gauge or table - in whatever shape it is
   * stored, as the page reads them: where every query those widgets make
   * comes from. No other widget asks the metric routes for anything.
   */
  metricWidgetSettings: Array<JSONObject>;
  /*
   * The variables the page's toolbar draws: a Telemetry Attribute
   * variable's pick is a filter on its key, in every query those widgets
   * make.
   */
  variables: Array<DashboardVariable>;
}

type GetPublicDashboardIdOrThrowFunction = (
  dashboardId: string | undefined,
) => ObjectID;

/*
 * A public route's :dashboardId. A value that is not a dashboard id at all
 * gets the answer an id no dashboard has gets.
 */
const getPublicDashboardIdOrThrow: GetPublicDashboardIdOrThrowFunction = (
  dashboardId: string | undefined,
): ObjectID => {
  if (!dashboardId || !ObjectID.isValidUUID(dashboardId)) {
    throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
  }

  return new ObjectID(dashboardId);
};

type FindVerifiedDomainDashboardIdFunction = (
  domain: string,
) => Promise<ObjectID | null>;

// The dashboard a verified custom domain is attached to, if any.
const findVerifiedDomainDashboardId: FindVerifiedDomainDashboardIdFunction =
  async (domain: string): Promise<ObjectID | null> => {
    const dashboardDomain: DashboardDomain | null =
      await DashboardDomainService.findOneBy({
        query: {
          fullDomain: domain,
          domain: {
            isVerified: true,
          } as any,
        },
        select: {
          dashboardId: true,
        },
        props: {
          isRoot: true,
        },
      });

    return dashboardDomain?.dashboardId || null;
  };

type ResolveDashboardIdOrThrowFunction = (
  dashboardIdOrDomain: string,
) => Promise<ObjectID>;

/*
 * Resolve the :dashboardIdOrDomain route param to a dashboard ID. Accepts
 * either a dashboard ID (UUID) or a verified custom dashboard domain —
 * same contract as the status page overview endpoint.
 */
const resolveDashboardIdOrThrow: ResolveDashboardIdOrThrowFunction = async (
  dashboardIdOrDomain: string,
): Promise<ObjectID> => {
  if (dashboardIdOrDomain && dashboardIdOrDomain.includes(".")) {
    const dashboardId: ObjectID | null =
      await findVerifiedDomainDashboardId(dashboardIdOrDomain);

    if (!dashboardId) {
      throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
    }

    return dashboardId;
  }

  return getPublicDashboardIdOrThrow(dashboardIdOrDomain);
};

type DashboardImageRelation = "faviconFile" | "logoFile" | "darkThemeLogoFile";

const DASHBOARD_IMAGE_MAX_AGE_SECONDS: number = 300;

export default class DashboardAPI extends BaseAPI<
  Dashboard,
  DashboardServiceType
> {
  /*
   * Direct in-process SEO lookup for the combined App container's Frontend
   * server (eliminating HTTP self-loopback to /api/dashboard/seo/:id) and
   * shared with the HTTP GET /seo/:dashboardIdOrDomain route.
   */
  public static async getSeoByIdOrDomain(
    dashboardIdOrDomain: string,
  ): Promise<
    | { status: "ok"; data: JSONObject; isOpenToEveryone: boolean }
    | { status: "not_found" }
  > {
    let dashboardId: ObjectID;

    try {
      dashboardId = await resolveDashboardIdOrThrow(dashboardIdOrDomain);
    } catch (err) {
      if (err instanceof NotFoundException) {
        return { status: "not_found" };
      }
      throw err;
    }

    const access: PublicDashboardAccessResult =
      await DashboardService.getPublicAccessForEveryone({
        dashboardId,
      });

    if (access.access === PublicDashboardAccess.NotFound) {
      return { status: "not_found" };
    }

    if (access.access === PublicDashboardAccess.Forbidden) {
      return {
        status: "ok",
        isOpenToEveryone: false,
        data: {
          _id: dashboardId.toString(),
          title: PUBLIC_DASHBOARD_DEFAULT_TITLE,
          description: PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION,
        },
      };
    }

    const isOpenToEveryone: boolean =
      access.access === PublicDashboardAccess.Granted;

    const seo: JSONObject | null = await DashboardReadCache.getOrReadSeo({
      dashboardId,
      variant: isOpenToEveryone ? "open" : "locked",
      read: async (): Promise<JSONObject | null> => {
        const dashboard: Dashboard | null = await DashboardService.findOneById({
          id: dashboardId,
          select: isOpenToEveryone
            ? {
                _id: true,
                name: true,
                pageTitle: true,
                description: true,
                pageDescription: true,
                theme: true,
              }
            : {
                _id: true,
                name: true,
                pageTitle: true,
                theme: true,
              },
          props: {
            isRoot: true,
          },
        });

        if (!dashboard) {
          return null;
        }

        return {
          _id: dashboard._id?.toString() || "",
          title:
            dashboard.pageTitle ||
            dashboard.name ||
            PUBLIC_DASHBOARD_DEFAULT_TITLE,
          description:
            (isOpenToEveryone
              ? dashboard.pageDescription || dashboard.description
              : "") || PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION,
          /*
           * Light, Dark or System, for the theme the page's HTML is sent
           * with, so a dark dashboard - and its password prompt - is dark
           * before the first paint. Read here the way the app reads it,
           * so the two servers that render the page never decide what an
           * empty column means. An IP allowlist's refusal above names
           * none: Access Denied shows nothing of the dashboard, and
           * follows the visitor.
           */
          [DASHBOARD_THEME_COLUMN]: parseDashboardTheme(dashboard.theme),
        };
      },
    });

    if (!seo) {
      return { status: "not_found" };
    }

    return {
      status: "ok",
      isOpenToEveryone,
      data: seo,
    };
  }

  private static async readCachedDashboardViewConfig(
    dashboardId: ObjectID,
  ): Promise<Dashboard | null> {
    return await DashboardReadCache.getOrReadViewConfig({
      dashboardId,
      read: async (): Promise<Dashboard | null> => {
        return await DashboardService.findOneById({
          id: dashboardId,
          select: {
            _id: true,
            projectId: true,
            dashboardViewConfig: true,
          },
          props: {
            isRoot: true,
          },
        });
      },
    });
  }

  private static async readDashboardImage(
    dashboardId: ObjectID,
    relation: DashboardImageRelation,
  ): Promise<{
    bytes: Buffer;
    fileType: string | undefined;
    name: string | undefined;
  } | null> {
    const dashboard: Dashboard | null = await DashboardService.findOneById({
      id: dashboardId,
      select: {
        _id: true,
        projectId: true,
        [relation]: SERVED_IMAGE_SELECT,
      },
      props: {
        isRoot: true,
      },
    });

    if (!dashboard) {
      return null;
    }

    const owned: File | undefined = FileOwnership.keepProjectFile(
      dashboard[relation],
      dashboard.projectId,
    );

    if (!owned || !owned.file) {
      return null;
    }

    let bytes: Buffer | null = null;
    const rawFile: unknown = owned.file;

    if (Buffer.isBuffer(rawFile)) {
      bytes = rawFile;
    } else if (
      rawFile &&
      typeof rawFile === "object" &&
      (rawFile as { value?: { data?: unknown } }).value &&
      Array.isArray((rawFile as { value: { data: unknown } }).value.data)
    ) {
      bytes = Buffer.from(
        (rawFile as { value: { data: Array<number> } }).value.data,
      );
    } else if (typeof rawFile === "string") {
      bytes = Buffer.from(rawFile, "base64");
    }

    if (!bytes || bytes.length === 0) {
      return null;
    }

    return {
      bytes,
      fileType: owned.fileType?.toString(),
      name: owned.name?.toString(),
    };
  }

  /*
   * Whether the visitor making this request may have the dashboard's
   * favicon, and whether any cache may keep it. The favicon is shown on the
   * password prompt and the sign-in page too, and the metadata names it
   * for them, so it is served to a visitor who has yet to enter the
   * password or sign in - kept by their own browser only. It is refused to
   * an address the IP allowlist does not name (403), and a dashboard the
   * link answers nobody for is refused in the words the logos' route uses.
   * Throws the refusal.
   */
  private static async checkFaviconAccess(
    dashboardId: ObjectID,
    req: ExpressRequest,
  ): Promise<{ isOpenToEveryone: boolean }> {
    const access: PublicDashboardAccessResult =
      await DashboardService.getPublicAccess({
        dashboardId,
        req,
      });

    if (
      access.access === PublicDashboardAccess.NotFound ||
      access.access === PublicDashboardAccess.Forbidden
    ) {
      throw access.error;
    }

    if (access.access !== PublicDashboardAccess.Granted) {
      return { isOpenToEveryone: false };
    }

    return {
      isOpenToEveryone:
        (await DashboardService.getPublicAccessForEveryone({ dashboardId }))
          .access === PublicDashboardAccess.Granted,
    };
  }

  /*
   * One of the dashboard's images, from its own route (#12479), with a
   * strong ETag - 304 for a browser that has it - and a Cache-Control that
   * lets any cache keep the image of a dashboard open to everyone, and only
   * the visitor's own browser keep that of one behind a password, a sign-in
   * or an IP allowlist. The logos are served only to a visitor the link
   * lets in, as the metadata and the view config name them only for such a
   * visitor; the favicon to its password prompt and sign-in page too
   * (checkFaviconAccess).
   */
  private static async serveDashboardImage(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    relation: DashboardImageRelation;
  }): Promise<void> {
    const dashboardId: ObjectID = await resolveDashboardIdOrThrow(
      data.req.params["dashboardIdOrDomain"] as string,
    );

    let isOpenToEveryone: boolean = false;

    if (data.relation === "faviconFile") {
      isOpenToEveryone = (
        await DashboardAPI.checkFaviconAccess(dashboardId, data.req)
      ).isOpenToEveryone;
    } else {
      const accessResult: {
        hasReadAccess: boolean;
        isOpenToEveryone?: boolean | undefined;
        error?: NotAuthenticatedException | ForbiddenException;
      } = await DashboardService.hasReadAccess({
        dashboardId,
        req: data.req,
      });

      if (!accessResult.hasReadAccess) {
        throw (
          accessResult.error ||
          new BadDataException("Access denied to this dashboard.")
        );
      }

      isOpenToEveryone = accessResult.isOpenToEveryone === true;
    }

    const image: CachedDashboardImage | null =
      await DashboardReadCache.getOrReadImage({
        dashboardId,
        relation: data.relation,
        read: () => {
          return DashboardAPI.readDashboardImage(dashboardId, data.relation);
        },
      });

    if (!image) {
      throw new NotFoundException("Dashboard image not found.");
    }

    const cacheControl: string = `${
      isOpenToEveryone ? "public" : "private"
    }, max-age=${DASHBOARD_IMAGE_MAX_AGE_SECONDS}`;

    Response.sendCachedFileResponse(data.req, data.res, image, cacheControl);
  }
  public constructor() {
    super(Dashboard, DashboardService);

    /*
     * POST /dashboard/import/convert-query-with-ai
     *
     * One query of a dashboard being imported from Grafana or Datadog that
     * no rule converted, converted by OneUptime AI when the person asks
     * (ImportQueryConversion): the PromQL, checked as the preview checks a
     * query, for the person to read and use. Nothing is created here; the
     * dashboard is created through its own create, afterwards.
     *
     * Asking takes the permission to create dashboards - it is the import's
     * create - and AI on for the project. Only the query and the variables'
     * names are sent, all from the person's own file.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}${DASHBOARD_IMPORT_CONVERT_QUERY_PATH}`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      ServerProductRoutes.refuseWhileOff(ProductKey.Dashboards),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID =
            CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertCanCreateTable({
            modelType: Dashboard,
            props,
            errorMessage:
              "Converting a query with OneUptime AI takes a role that can create dashboards.",
          });

          const request: ImportQueryConversionRequest =
            readImportQueryConversionRequest(req.body);

          const result: ImportQueryConversionResult =
            await ImportQueryConversion.convert({
              projectId,
              userId: props.userId,
              language: request.language,
              query: request.query,
              variableNames: request.variableNames,
              isForMonitor: false,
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
     * Rate limiting for the anonymous public dashboard surface. Nginx exposes
     * every route below under /public-dashboard-api and rewrites it to
     * /api/dashboard before it reaches us, so this router IS that prefix and
     * the limiter goes on all of it uniformly rather than on the handful of
     * routes that happen to be the most expensive today.
     *
     * Registered ahead of UserMiddleware so a flood is rejected before it
     * costs a session lookup. See PublicDashboardRateLimit for the budgets
     * and for why the two buckets fail in opposite directions when Redis is
     * unreachable.
     */
    const publicDashboardRateLimit: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = PublicDashboardRateLimit.getMiddleware(
      PublicDashboardRateLimitBucket.Read,
    );

    /*
     * /promql-query evaluates a PromQL query per request: a budget of its
     * own, per dashboard and visitor (issue #10226).
     */
    const publicDashboardPromQLRateLimit: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = PublicDashboardRateLimit.getMiddleware(
      PublicDashboardRateLimitBucket.PromQL,
    );

    /*
     * /master-password verifies a bcrypt hash per request, so unthrottled it
     * is an online password-guessing oracle that also burns a CPU-bound hash
     * per guess. Its own, much tighter bucket.
     */
    const masterPasswordRateLimit: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = PublicDashboardRateLimit.getMiddleware(
      PublicDashboardRateLimitBucket.MasterPassword,
    );

    /*
     * The page head of a dashboard's public link: its title and description,
     * resolved by dashboard ID or custom domain. The public dashboard's own
     * server asks for it once per page and renders it for whoever loads the
     * page, so it holds only what the link shows EVERY visitor - decided for
     * a visitor nothing is known about, never for whoever happens to ask:
     *
     *   anyone with the link     the title, the description and the
     *                            theme
     *   ... and a password       the title and the theme (its password
     *                            prompt shows them)
     *   only people who sign in  the title and the theme (its sign-in page
     *                            shows them)
     *   an IP allowlist          the generic title and description: a
     *                            visitor outside the list sees nothing of the
     *                            dashboard, but the link still answers, so
     *                            its llms.txt can point an allowed agent at
     *                            the overview, which checks the address
     *   anything else            nothing: not found, like a missing dashboard
     *
     * "Anything else" is a dashboard shared only with its project, an
     * archived one, and one that does not exist.
     */
    this.router.get(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/seo/:dashboardIdOrDomain`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const result:
            | { status: "ok"; data: JSONObject; isOpenToEveryone: boolean }
            | { status: "not_found" } = await DashboardAPI.getSeoByIdOrDomain(
            req.params["dashboardIdOrDomain"] as string,
          );

          if (result.status === "not_found") {
            throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
          }

          return Response.sendJsonObjectResponse(req, res, result.data);
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Each of a public dashboard's images from its own route - the favicon,
     * the logo and the dark theme logo - where the public app loads them
     * (#12479), held to the dashboard's project, behind the same rate limit
     * as every public route, and cached by ETag (serveDashboardImage). The
     * logos answer only a visitor the link lets in; the favicon answers its
     * password prompt and sign-in page too, as the metadata does.
     */
    const registerDashboardImageRoute: (
      segment: string,
      relation: DashboardImageRelation,
    ) => void = (segment: string, relation: DashboardImageRelation): void => {
      this.router.get(
        `${new this.entityType()
          .getCrudApiPath()
          ?.toString()}/${segment}/:dashboardIdOrDomain`,
        publicDashboardRateLimit,
        UserMiddleware.getPublicRouteUserMiddleware,
        async (
          req: ExpressRequest,
          res: ExpressResponse,
          next: NextFunction,
        ) => {
          try {
            await DashboardAPI.serveDashboardImage({
              req,
              res,
              relation,
            });
          } catch (err) {
            next(err);
          }
        },
      );
    };

    // The favicon: also for the password prompt and the sign-in page.
    registerDashboardImageRoute("favicon", "faviconFile");
    registerDashboardImageRoute("logo", "logoFile");
    registerDashboardImageRoute("dark-theme-logo", "darkThemeLogoFile");

    /*
     * Shared handler for the public overview endpoint. Registered for both
     * POST and GET (machine-readable access for crawlers / AI agents that
     * only issue plain GET requests — discovered via llms.txt on public
     * dashboard URLs) so the authentication and authorization path can
     * never drift between the two methods. It does not read req.body.
     */
    const overviewHandler: (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ) => Promise<void> = async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const dashboardId: ObjectID = await resolveDashboardIdOrThrow(
          req.params["dashboardIdOrDomain"] as string,
        );

        // Check read access (handles public check, IP whitelist, master password)
        const accessResult: {
          hasReadAccess: boolean;
          error?: NotAuthenticatedException | ForbiddenException;
        } = await DashboardService.hasReadAccess({
          dashboardId,
          req,
        });

        if (!accessResult.hasReadAccess) {
          throw (
            accessResult.error ||
            new BadDataException("Access denied to this dashboard.")
          );
        }

        const overview: JSONObject | null =
          await DashboardReadCache.getOrReadOverview({
            dashboardId,
            read: async (): Promise<JSONObject | null> => {
              const dashboard: Dashboard | null =
                await DashboardService.findOneById({
                  id: dashboardId,
                  select: {
                    _id: true,
                    name: true,
                    description: true,
                    pageTitle: true,
                    pageDescription: true,
                    dashboardViewConfig: true,
                  },
                  props: {
                    isRoot: true,
                  },
                });

              if (!dashboard) {
                return null;
              }

              /*
               * Everything below is derived from columns the public /metadata and
               * /view-config endpoints already serve to anonymous viewers — the
               * overview only reshapes them into a single GET-able document, and
               * applies the same external-Data-Source strip /view-config does.
               */
              const publicViewConfig: DashboardViewConfig | null =
                PublicDashboardViewConfig.sanitize(
                  dashboard.dashboardViewConfig,
                );

              /*
               * The widgets are summarised as the public page draws them, in
               * every shape they can be stored in (issue #6297), and the metrics
               * listed are exactly those the public metric routes serve.
               */
              const drawnViewConfig: DashboardViewConfig =
                DashboardAPI.getDrawnViewConfig(dashboard);

              return {
                _id: dashboard._id?.toString() || "",
                name: dashboard.name || "Dashboard",
                description: dashboard.description || "",
                pageTitle: dashboard.pageTitle || "",
                pageDescription: dashboard.pageDescription || "",
                components:
                  DashboardAPI.buildPublicComponentSummaries(drawnViewConfig),
                metricsUsed: Array.from(
                  DashboardAPI.collectDashboardMetricNames(
                    DashboardAPI.getPublicMetricSources(drawnViewConfig)
                      .metricWidgetSettings,
                  ),
                ).sort(),
                dashboardViewConfig: publicViewConfig
                  ? JSONFunctions.serialize(publicViewConfig as any)
                  : null,
              };
            },
          });

        if (!overview) {
          throw new NotFoundException("Dashboard not found");
        }

        return Response.sendJsonObjectResponse(req, res, overview);
      } catch (err) {
        next(err);
      }
    };

    const overviewApiPath: string = `${new this.entityType()
      .getCrudApiPath()
      ?.toString()}/overview/:dashboardIdOrDomain`;

    this.router.post(
      overviewApiPath,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      overviewHandler,
    );

    /*
     * GET variant of the overview endpoint. Same middleware and same handler
     * as the POST route above — non-public dashboards are rejected for
     * unauthenticated callers exactly as they are on POST.
     */
    this.router.get(
      overviewApiPath,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      overviewHandler,
    );

    /*
     * The dashboard a verified custom domain shows, for the public app on
     * that domain. It answers only for a dashboard whose public link
     * answers: a domain whose dashboard is shared only with its project, or
     * archived, reads like a domain no dashboard has. Whether the link
     * answers at all is the same for every visitor; the address and the
     * password are for the routes the app calls next.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/domain`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          if (!req.body["domain"]) {
            throw new BadDataException("domain is required in request body");
          }

          const dashboardId: ObjectID | null =
            await findVerifiedDomainDashboardId(req.body["domain"] as string);

          if (
            !dashboardId ||
            (await DashboardService.getPublicAccessForEveryone({ dashboardId }))
              .access === PublicDashboardAccess.NotFound
          ) {
            throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
          }

          return Response.sendJsonObjectResponse(req, res, {
            dashboardId: dashboardId.toString(),
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * What the public dashboard app loads first: the dashboard's name, page
     * title, favicon, theme and whether its link asks for the password -
     * and, once the visitor may view it, its description, page description
     * and logo.
     *
     * Decided before anything is read, for the visitor asking (their address
     * and unlock cookie), by the rule every public route keeps
     * (DashboardService.getPublicAccess):
     *
     *   Granted           the whole answer
     *   PasswordRequired  only what the password prompt shows: the name, the
     *                     page title, the favicon and the theme
     *   SignInRequired    only what the sign-in page shows: the same - and
     *                     nothing of who may sign in (#10250)
     *   Forbidden         403, the IP allowlist's refusal
     *   NotFound          404 "Dashboard not found", word for word what an id
     *                     no dashboard has gets: a dashboard shared only with
     *                     its project, or archived, says nothing about itself
     *
     * The app asks for the images by their routes ({ "images": "routes" },
     * #12479): the favicon and the logo are then named by their files
     * (faviconFileId, logoFileId), and only whose each is is read. Asked
     * without, as a tab still running the app from before asks, they are
     * sent as their bytes (faviconFile, logoFile), as that app draws them.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/metadata/:dashboardId`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = getPublicDashboardIdOrThrow(
            req.params["dashboardId"],
          );

          const access: PublicDashboardAccessResult =
            await DashboardService.getPublicAccess({
              dashboardId,
              req,
            });

          if (access.access === PublicDashboardAccess.NotFound) {
            throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
          }

          if (access.access === PublicDashboardAccess.Forbidden) {
            throw access.error;
          }

          const isUnlocked: boolean =
            access.access === PublicDashboardAccess.Granted;

          const isImagesByRoute: boolean =
            isPublicDashboardImagesByRouteRequest(req.body);

          const imageSelect: Select<File> = isImagesByRoute
            ? SERVED_IMAGE_OWNERSHIP_SELECT
            : SERVED_IMAGE_SELECT;

          const dashboard: Dashboard | null =
            await DashboardService.findOneById({
              id: dashboardId,
              select: isUnlocked
                ? {
                    _id: true,
                    // Only to hold its images to its project; never sent.
                    projectId: true,
                    name: true,
                    pageTitle: true,
                    faviconFile: imageSelect,
                    theme: true,
                    description: true,
                    pageDescription: true,
                    logoFile: imageSelect,
                  }
                : {
                    _id: true,
                    projectId: true,
                    name: true,
                    pageTitle: true,
                    faviconFile: imageSelect,
                    theme: true,
                  },
              props: {
                isRoot: true,
              },
            });

          if (!dashboard) {
            throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
          }

          /*
           * Who is signed in, once a private user is (#10250): their
           * address, from their own row, for the page's Sign Out - and
           * nothing for anybody else.
           */
          const signedInAs: string | null =
            isUnlocked && access.isSignInRequired
              ? await DashboardService.getSignedInPrivateUserEmail({
                  dashboardId,
                  req,
                })
              : null;

          return Response.sendJsonObjectResponse(req, res, {
            _id: dashboard._id?.toString() || "",
            name: dashboard.name || "Dashboard",
            // Only a public dashboard's link answers at all.
            isPublicDashboard: true,
            /*
             * Whether the public link asks for the password, by the rule the
             * server enforces (Types/Dashboard/DashboardAccess) - still true
             * once this visitor has entered it.
             */
            enableMasterPassword: access.isMasterPasswordRequired,
            /*
             * Whether it asks its visitors to sign in instead, by the same
             * rule - still true once this visitor has - and who has.
             */
            requireSignIn: access.isSignInRequired,
            signedInAs: signedInAs,
            pageTitle: dashboard.pageTitle || "",
            // Its images only when they are files of its own project.
            ...(isImagesByRoute
              ? {
                  faviconFileId: DashboardAPI.getFileId(
                    FileOwnership.keepProjectFile(
                      dashboard.faviconFile,
                      dashboard.projectId,
                    ),
                  ),
                }
              : {
                  faviconFile: DashboardAPI.getFileAsBase64JSONObject(
                    FileOwnership.keepProjectFile(
                      dashboard.faviconFile,
                      dashboard.projectId,
                    ),
                  ),
                }),
            /*
             * Light, Dark or System: how the dashboard looks to visitors,
             * its password prompt included, read the way the page's HTML
             * was sent it (/seo).
             */
            [DASHBOARD_THEME_COLUMN]: parseDashboardTheme(dashboard.theme),
            /*
             * The rest stays behind the password: the keys are always
             * there, empty until this visitor may view the dashboard.
             */
            description: isUnlocked ? dashboard.description || "" : "",
            pageDescription: isUnlocked ? dashboard.pageDescription || "" : "",
            ...(isImagesByRoute
              ? {
                  logoFileId: isUnlocked
                    ? DashboardAPI.getFileId(
                        FileOwnership.keepProjectFile(
                          dashboard.logoFile,
                          dashboard.projectId,
                        ),
                      )
                    : null,
                }
              : {
                  logoFile: isUnlocked
                    ? DashboardAPI.getFileAsBase64JSONObject(
                        FileOwnership.keepProjectFile(
                          dashboard.logoFile,
                          dashboard.projectId,
                        ),
                      )
                    : null,
                }),
          });
        } catch (err) {
          next(err);
        }
      },
    );

    // Public view-config endpoint - returns dashboard view config for the public viewer
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/view-config/:dashboardId`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = new ObjectID(
            req.params["dashboardId"] as string,
          );

          // Check read access (handles public check, IP whitelist, master password)
          const accessResult: {
            hasReadAccess: boolean;
            error?: NotAuthenticatedException | ForbiddenException;
          } = await DashboardService.hasReadAccess({
            dashboardId,
            req,
          });

          if (!accessResult.hasReadAccess) {
            throw (
              accessResult.error ||
              new BadDataException("Access denied to this dashboard.")
            );
          }

          /*
           * The app asks for the logos by their routes (#12479), as the
           * metadata's images: named by their files, and only whose each
           * is read. Asked without, as a tab still running the app from
           * before asks, they are sent as their bytes.
           */
          const isImagesByRoute: boolean =
            isPublicDashboardImagesByRouteRequest(req.body);

          const imageSelect: Select<File> = isImagesByRoute
            ? SERVED_IMAGE_OWNERSHIP_SELECT
            : SERVED_IMAGE_SELECT;

          const dashboard: Dashboard | null =
            await DashboardService.findOneById({
              id: dashboardId,
              select: {
                _id: true,
                // Only to hold its logos to its project; never sent.
                projectId: true,
                name: true,
                description: true,
                dashboardViewConfig: true,
                pageTitle: true,
                pageDescription: true,
                logoFile: imageSelect,
                darkThemeLogoFile: imageSelect,
              },
              props: {
                isRoot: true,
              },
            });

          if (!dashboard) {
            throw new NotFoundException("Dashboard not found");
          }

          const publicViewConfig: DashboardViewConfig | null =
            PublicDashboardViewConfig.sanitize(dashboard.dashboardViewConfig);

          return Response.sendJsonObjectResponse(req, res, {
            _id: dashboard._id?.toString() || "",
            name: dashboard.name || "Dashboard",
            description: dashboard.description || "",
            pageTitle: dashboard.pageTitle || "",
            pageDescription: dashboard.pageDescription || "",
            /*
             * Its logo, and the logo for its dark theme, drawn instead of
             * the logo while the page is dark - each only when it is a file
             * of its own project. The dark theme logo only here: the page
             * draws its header from this answer, and /metadata's logo is
             * read by nobody.
             */
            ...(isImagesByRoute
              ? {
                  logoFileId: DashboardAPI.getFileId(
                    FileOwnership.keepProjectFile(
                      dashboard.logoFile,
                      dashboard.projectId,
                    ),
                  ),
                  darkThemeLogoFileId: DashboardAPI.getFileId(
                    FileOwnership.keepProjectFile(
                      dashboard.darkThemeLogoFile,
                      dashboard.projectId,
                    ),
                  ),
                }
              : {
                  logoFile: DashboardAPI.getFileAsBase64JSONObject(
                    FileOwnership.keepProjectFile(
                      dashboard.logoFile,
                      dashboard.projectId,
                    ),
                  ),
                  darkThemeLogoFile: DashboardAPI.getFileAsBase64JSONObject(
                    FileOwnership.keepProjectFile(
                      dashboard.darkThemeLogoFile,
                      dashboard.projectId,
                    ),
                  ),
                }),
            /*
             * External Data Source widgets are stripped: they cannot render
             * for an anonymous viewer, and their config IS the query — raw
             * SQL / PromQL naming internal tables, jobs, and instances.
             *
             * The null stays null. JSONFunctions.serialize(null) returns
             * `{}`, and the public page falls back to a default config only
             * on a FALSY value — an empty object is truthy, so it would sail
             * through and the canvas would read `.components.length` off
             * undefined.
             */
            dashboardViewConfig: publicViewConfig
              ? JSONFunctions.serialize(publicViewConfig as any)
              : null,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Public attribute-value lookup for dashboard variables.
     *
     * The private `/telemetry/metrics/get-attribute-values` route requires
     * a logged-in session; public dashboards have no session, so we mirror
     * the behaviour here scoped to the dashboard's owning projectId.
     * Authorization reuses DashboardService.hasReadAccess (public flag, IP
     * whitelist, master password) — never falls back to project-wide read.
     *
     * The requested attribute key is additionally allowlisted against the
     * keys this dashboard's own variables bind to. Project scoping alone is
     * not enough here: the underlying query is a SELECT DISTINCT over the
     * attribute map of every log, span, metric and exception in the project,
     * so an unrestricted key would let anyone holding a public dashboard id
     * read `user.email`, `db.statement`, `http.url`, ... out of telemetry the
     * dashboard never renders (GHSA-w332-x78m-vf3v).
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/attribute-values/:dashboardId`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = new ObjectID(
            req.params["dashboardId"] as string,
          );

          const accessResult: {
            hasReadAccess: boolean;
            error?: NotAuthenticatedException | ForbiddenException;
          } = await DashboardService.hasReadAccess({
            dashboardId,
            req,
          });

          if (!accessResult.hasReadAccess) {
            throw (
              accessResult.error ||
              new BadDataException("Access denied to this dashboard.")
            );
          }

          const attributeKey: unknown = req.body
            ? req.body["attributeKey"]
            : undefined;

          if (typeof attributeKey !== "string" || !attributeKey.trim()) {
            throw new BadDataException("attributeKey is required.");
          }

          const telemetryTypeRaw: string | undefined =
            req.body && (req.body["telemetryType"] as string);
          let telemetryType: TelemetryType = TelemetryType.Metric;
          if (telemetryTypeRaw) {
            const match: TelemetryType | undefined = (
              Object.values(TelemetryType) as Array<string>
            ).includes(telemetryTypeRaw)
              ? (telemetryTypeRaw as TelemetryType)
              : undefined;
            if (match) {
              telemetryType = match;
            }
          }

          const dashboard: Dashboard | null =
            await DashboardAPI.readCachedDashboardViewConfig(dashboardId);

          if (!dashboard || !dashboard.projectId) {
            throw new NotFoundException("Dashboard not found");
          }

          /*
           * Only the attribute keys this dashboard's own variable dropdowns
           * offer may be read. Variable interpolation only ever substitutes
           * a variable's VALUE into a widget filter — never its key — so the
           * stored view config is an exact allowlist. A dashboard with no
           * telemetry-attribute variables has nothing to look up and is
           * refused outright. The variables are the ones the public page's
           * toolbar draws, in every shape they can be stored in (issue
           * #6297).
           */
          const requestedAttributeKey: string = attributeKey.trim();

          const allowedAttributeKeys: Set<string> =
            DashboardAPI.collectDashboardVariableAttributeKeys(
              DashboardAPI.getDrawnViewConfig(dashboard).variables,
            );

          if (!allowedAttributeKeys.has(requestedAttributeKey)) {
            throw new BadDataException(
              "This attribute is not part of this dashboard.",
            );
          }

          /*
           * A variable that picks among one kind of resource lists that
           * kind's values only - the kind the stored variable names, never
           * one the request makes up (issue #11258).
           */
          const resourceScope: DashboardResourceScope | undefined =
            PublicDashboardResourceScopes.getAttributeValueScope({
              variables: DashboardAPI.getDrawnViewConfig(dashboard).variables,
              attributeKey: requestedAttributeKey,
              requestedScope: req.body ? req.body["resourceScope"] : undefined,
            });

          const values: Array<string> =
            await TelemetryAttributeService.fetchAttributeValues({
              projectId: dashboard.projectId,
              telemetryType,
              attributeKey: requestedAttributeKey,
              ...(resourceScope ? { resourceScope } : {}),
            });

          return Response.sendJsonObjectResponse(req, res, {
            values,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Public metric-type lookup for dashboard charts.
     *
     * The private `/metric-type/get-list` CRUD route requires a logged-in
     * session with Telemetry read permission; public dashboards have no
     * session, so the shared chart code used to fall through to it, 401 →
     * the global API error handler redirected the viewer to /accounts/login.
     * Mirror it here scoped to the dashboard's owning projectId.
     * Authorization reuses DashboardService.hasReadAccess (public flag, IP
     * whitelist, master password) — never falls back to project-wide read.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/metric-types/:dashboardId`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = new ObjectID(
            req.params["dashboardId"] as string,
          );

          const accessResult: {
            hasReadAccess: boolean;
            error?: NotAuthenticatedException | ForbiddenException;
          } = await DashboardService.hasReadAccess({
            dashboardId,
            req,
          });

          if (!accessResult.hasReadAccess) {
            throw (
              accessResult.error ||
              new BadDataException("Access denied to this dashboard.")
            );
          }

          const dashboard: Dashboard | null =
            await DashboardAPI.readCachedDashboardViewConfig(dashboardId);

          if (!dashboard || !dashboard.projectId) {
            throw new NotFoundException("Dashboard not found");
          }

          /*
           * Only expose metric types the dashboard actually charts, so a
           * public viewer cannot enumerate the owning project's full metric
           * catalog: the metrics of the widgets the public page draws, as
           * metrics-aggregate allows them (issue #6297).
           */
          const allowedMetricNames: Set<string> =
            DashboardAPI.collectDashboardMetricNames(
              DashboardAPI.getPublicMetricSources(
                DashboardAPI.getDrawnViewConfig(dashboard),
              ).metricWidgetSettings,
            );

          if (allowedMetricNames.size === 0) {
            return Response.sendJsonObjectResponse(req, res, {
              metricTypes: [],
            });
          }

          /*
           * Read by their names (#10691): the project's first 10,000 by name
           * never had a drawn metric that sorts past them, and the public
           * page charted it with no unit and no kind of counter.
           */
          const metricTypes: Array<MetricType> = await MetricTypeService.findBy(
            {
              query: {
                projectId: dashboard.projectId,
                name: new Includes(Array.from(allowedMetricNames)),
              },
              select: {
                name: true,
                unit: true,
                isMonotonic: true,
                aggregationTemporality: true,
              },
              skip: 0,
              limit: LIMIT_PER_PROJECT,
              sort: {
                name: SortOrder.Ascending,
              },
              props: {
                isRoot: true,
              },
            },
          );

          return Response.sendJsonObjectResponse(req, res, {
            metricTypes: metricTypes
              .filter((metricType: MetricType) => {
                return Boolean(
                  metricType.name && allowedMetricNames.has(metricType.name),
                );
              })
              .map((metricType: MetricType) => {
                return DashboardAPI.toPublicMetricType(metricType);
              }),
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Public metric aggregation for dashboard charts/values/gauges/tables.
     *
     * Mirrors the private `/metrics/aggregate` route (which requires a
     * logged-in session). The client-supplied projectId is IGNORED and the
     * aggregation is pinned to the dashboard's owning projectId, so a public
     * viewer can only read metrics belonging to this dashboard's project and
     * never another tenant's. Authorization reuses
     * DashboardService.hasReadAccess.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/metrics-aggregate/:dashboardId`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = new ObjectID(
            req.params["dashboardId"] as string,
          );

          const accessResult: {
            hasReadAccess: boolean;
            error?: NotAuthenticatedException | ForbiddenException;
          } = await DashboardService.hasReadAccess({
            dashboardId,
            req,
          });

          if (!accessResult.hasReadAccess) {
            throw (
              accessResult.error ||
              new BadDataException("Access denied to this dashboard.")
            );
          }

          if (!req.body || !req.body["aggregateBy"]) {
            throw new BadDataException("aggregateBy is required.");
          }

          const dashboard: Dashboard | null =
            await DashboardAPI.readCachedDashboardViewConfig(dashboardId);

          if (!dashboard || !dashboard.projectId) {
            throw new NotFoundException("Dashboard not found");
          }

          const aggregateBy: AggregateBy<Metric> = {
            ...(JSONFunctions.deserialize(
              req.body["aggregateBy"] as JSONObject,
            ) as unknown as AggregateBy<Metric>),
            /*
             * Run as root: authorization is already enforced by hasReadAccess
             * above and the project scope is pinned below.
             */
            props: {
              isRoot: true,
            },
          };

          /*
           * Every allowlist below is read from the same place: the widgets
           * the public page draws that chart metrics, and the variables its
           * toolbar draws, each as the page reads it - in every shape the
           * config can be stored in (issue #6297). So a request is allowed
           * exactly what one of those widgets can ask for, and a widget the
           * page does not draw - a Data Source widget, a type this version
           * does not draw, text that says no widget - unlocks nothing.
           */
          const metricSources: PublicDashboardMetricSources =
            DashboardAPI.getPublicMetricSources(
              DashboardAPI.getDrawnViewConfig(dashboard),
            );

          /*
           * Restrict aggregation to the metric names this dashboard actually
           * charts. Without this, a public viewer who knows the dashboard ID
           * could aggregate any metric in the owning project. Variable
           * interpolation only rewrites attribute filters, never the metric
           * name, so the stored view config is an exact allowlist.
           */
          const allowedMetricNames: Set<string> =
            DashboardAPI.collectDashboardMetricNames(
              metricSources.metricWidgetSettings,
            );

          /*
           * Read the query through an OWN-properties copy. JSON.parse turns a
           * literal "__proto__" member into a real own key and
           * JSONFunctions.deserialize copies it with `newVal[key] = ...`,
           * which fires Object.prototype's __proto__ setter — so a plain
           * `query["name"]` lookup walks the prototype chain and sees a name
           * that a later own-properties spread would silently drop, leaving
           * the aggregation with no metric predicate at all. The check and
           * the object that reaches the database must read the same keys.
           */
          const requestedQuery: Record<string, unknown> =
            aggregateBy.query &&
            typeof aggregateBy.query === "object" &&
            !Array.isArray(aggregateBy.query)
              ? { ...(aggregateBy.query as Record<string, unknown>) }
              : {};

          const requestedMetricName: unknown = requestedQuery["name"];

          if (
            typeof requestedMetricName !== "string" ||
            !allowedMetricNames.has(requestedMetricName)
          ) {
            throw new BadDataException(
              "This metric is not part of this dashboard.",
            );
          }

          /*
           * Pinning the metric name is not enough on its own: a grouped
           * aggregation echoes each group's key back in the result rows, so
           * `groupByAttributeKeys: ["enduser.id"]` — or the blunter
           * `groupBy: { attributes: true }`, which returns the WHOLE
           * attribute map — turns an allowlisted metric into a reader for
           * attribute values the widget never renders. Both grouping
           * dimensions are therefore allowlisted against the stored view
           * config as well; interpolation never rewrites either of them.
           */
          const allowedGroupByAttributeKeys: Set<string> =
            DashboardAPI.collectDashboardGroupByAttributeKeys(
              metricSources.metricWidgetSettings,
            );
          const requestedGroupByAttributeKeys: unknown =
            aggregateBy.groupByAttributeKeys;

          /*
           * `null` means "not grouped" here: JSONFunctions.serialize drops
           * undefined but preserves null, and both downstream sinks already
           * treat a null grouping as absent.
           */
          if (
            requestedGroupByAttributeKeys !== undefined &&
            requestedGroupByAttributeKeys !== null
          ) {
            if (!Array.isArray(requestedGroupByAttributeKeys)) {
              throw new BadDataException(
                "groupByAttributeKeys must be an array of attribute keys.",
              );
            }

            for (const requestedKey of requestedGroupByAttributeKeys) {
              if (
                typeof requestedKey !== "string" ||
                !allowedGroupByAttributeKeys.has(requestedKey)
              ) {
                throw new BadDataException(
                  "This attribute is not part of this dashboard.",
                );
              }
            }
          }

          const allowedGroupByColumns: Set<string> =
            DashboardAPI.collectDashboardGroupByColumns(
              metricSources.metricWidgetSettings,
            );
          const requestedGroupBy: unknown = aggregateBy.groupBy;

          if (requestedGroupBy !== undefined && requestedGroupBy !== null) {
            if (
              typeof requestedGroupBy !== "object" ||
              Array.isArray(requestedGroupBy)
            ) {
              throw new BadDataException("groupBy must be an object.");
            }

            for (const requestedColumn of Object.keys(requestedGroupBy)) {
              if (!allowedGroupByColumns.has(requestedColumn)) {
                throw new BadDataException(
                  "This grouping is not part of this dashboard.",
                );
              }
            }

            /*
             * Hand the SQL builder the same keys this guard validated. The
             * guard reads Object.keys but the GROUP BY builder walks the
             * object with for...in, so an inherited key would otherwise
             * reach the query without ever being checked.
             */
            aggregateBy.groupBy = {
              ...(requestedGroupBy as Record<string, unknown>),
            } as typeof aggregateBy.groupBy;
          }

          /*
           * The client never chooses what is aggregated over what: every
           * widget aggregates `value` over `time`. Left open, an anonymous
           * caller could aggregate `attributes` instead — `max(attributes)`
           * returns the whole map and the row mapper passes non-numeric
           * aggregates through untouched, handing back a full attribute map
           * per time bucket.
           */
          if (aggregateBy.aggregateColumnName !== "value") {
            throw new BadDataException("Invalid aggregateColumnName.");
          }

          if (aggregateBy.aggregationTimestampColumnName !== "time") {
            throw new BadDataException(
              "Invalid aggregationTimestampColumnName.",
            );
          }

          // Never let an anonymous caller choose an unbounded page.
          aggregateBy.limit = Math.min(
            Math.max(Number(aggregateBy.limit) || LIMIT_PER_PROJECT, 1),
            LIMIT_PER_PROJECT,
          );
          aggregateBy.skip = Math.max(Number(aggregateBy.skip) || 0, 0);

          /*
           * Security: the client does not get to choose what is filtered on a
           * public, unauthenticated endpoint. Rebuild the query from the
           * fields the dashboard's own widgets legitimately send — the
           * allowlisted metric name, the time window, attribute filters on
           * keys those widgets already filter by, and the services the
           * saved query is read for — and pin the project. Everything else
           * the client sent is dropped rather than merged: a foreign
           * projectId, a filter on an arbitrary attribute key used as a
           * blind ILIKE oracle, a key smuggled in on the prototype
           * (GHSA-w332-x78m-vf3v).
           */
          const allowedFilterAttributeKeys: Set<string> =
            DashboardAPI.collectDashboardFilterAttributeKeys(metricSources);

          const requestedAttributes: unknown = requestedQuery["attributes"];

          /*
           * The kind of resource a stored variable picks among is kept to
           * here as on the signed-in board: its filters are added when the
           * request leaves them out, and a key only the kind names is taken
           * only as the kind writes it (PublicDashboardResourceScopes,
           * issue #11258).
           */
          const sanitizedAttributes: Record<string, unknown> =
            PublicDashboardResourceScopes.getMetricQueryAttributes({
              requestedAttributes:
                requestedAttributes &&
                typeof requestedAttributes === "object" &&
                !Array.isArray(requestedAttributes)
                  ? { ...(requestedAttributes as Record<string, unknown>) }
                  : {},
              allowedFilterAttributeKeys,
              variables: metricSources.variables,
            });

          /*
           * The services the query is read for come from the saved
           * dashboard, never from the request (issue #6280). A chart saved
           * with a service filter charts those services only; a public
           * request names which saved query of this metric it is - its
           * services as `primaryEntityId: Includes(ids)`, or none for a
           * query saved for every service - and is read for that query's
           * services as saved. Services no query of this metric is saved
           * with, some or more of them, every service when each of its
           * queries is limited to some, and any other filter on the column
           * are refused (PublicDashboardMetricServices). The services are
           * read from the very settings the metric names are.
           */
          const serviceQuery: { primaryEntityId?: Includes } =
            PublicDashboardMetricServices.getServiceQuery({
              savedServices: PublicDashboardMetricServices.getSavedServices(
                metricSources.metricWidgetSettings,
              ),
              metricName: requestedMetricName,
              requestedServiceFilter: requestedQuery["primaryEntityId"],
            });

          aggregateBy.query = {
            name: requestedMetricName,
            ...(requestedQuery["time"] !== undefined
              ? { time: requestedQuery["time"] }
              : {}),
            ...(Object.keys(sanitizedAttributes).length > 0
              ? { attributes: sanitizedAttributes }
              : {}),
            ...serviceQuery,
            projectId: dashboard.projectId,
          } as unknown as typeof aggregateBy.query;

          const responseBody: JSONObject =
            await DashboardReadCache.getOrQuery<JSONObject>({
              dashboardId,
              endpoint: "metrics-aggregate",
              keyPayload: {
                query: aggregateBy.query,
                aggregationType: aggregateBy.aggregationType,
                aggregateColumnName: aggregateBy.aggregateColumnName,
                aggregationTimestampColumnName:
                  aggregateBy.aggregationTimestampColumnName,
                aggregationInterval: aggregateBy.aggregationInterval,
                startTimestamp: aggregateBy.startTimestamp,
                endTimestamp: aggregateBy.endTimestamp,
                groupBy: aggregateBy.groupBy,
                sort: aggregateBy.sort,
                limit: aggregateBy.limit,
                skip: aggregateBy.skip,
                timezone: aggregateBy.timezone,
              },
              read: async (): Promise<JSONObject> => {
                const aggregateResult: AggregatedResult =
                  await MetricService.aggregateBy(aggregateBy);

                return {
                  ...(aggregateResult as unknown as JSONObject),
                };
              },
            });

          return Response.sendJsonObjectResponse(req, res, responseBody);
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Public resource lists for non-metric dashboard widgets (incident /
     * alert / monitor / trace / log / kubernetes / docker / host lists).
     *
     * Each widget renders a fixed set of columns; the server-owned widget
     * policy pins the select to exactly those columns and forces the
     * project scope to the dashboard's project, so a public viewer can only
     * read the data the widget was built to show, for this dashboard's
     * project. Authorization reuses DashboardService.hasReadAccess.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/resource-list/:dashboardId/:resourceType`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const resourceType: string = req.params["resourceType"] as string;
          const config: PublicDashboardResourceConfig | undefined =
            PUBLIC_DASHBOARD_RESOURCES[resourceType];

          if (!config) {
            throw new BadDataException(
              `Unsupported dashboard resource type: ${resourceType}`,
            );
          }

          await DashboardAPI.servePublicResourceList({ req, res, config });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Public SLO history aggregation for the SLO widget's Chart display.
     *
     * The SLO's CURRENT numbers come back through /resource-list/.../slo
     * like every other widget's data; this route serves the time SERIES
     * behind them, which lives in ClickHouse and so needs an aggregation
     * rather than a list.
     *
     * Nothing the caller sends selects data. The SLO and the series are
     * read out of the stored widget (identified by componentId), the
     * aggregation columns are fixed, the bucket size is recomputed from the
     * window, and the project is pinned to the dashboard's — so the only
     * caller-supplied input that survives is the time window itself.
     * Authorization reuses DashboardService.hasReadAccess.
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/slo-history-aggregate/:dashboardId`,
      publicDashboardRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = new ObjectID(
            req.params["dashboardId"] as string,
          );

          const accessResult: {
            hasReadAccess: boolean;
            error?: NotAuthenticatedException | ForbiddenException;
          } = await DashboardService.hasReadAccess({
            dashboardId,
            req,
          });

          if (!accessResult.hasReadAccess) {
            throw (
              accessResult.error ||
              new BadDataException("Access denied to this dashboard.")
            );
          }

          if (!req.body || !req.body["aggregateBy"]) {
            throw new BadDataException("aggregateBy is required.");
          }

          const dashboard: Dashboard | null =
            await DashboardAPI.readCachedDashboardViewConfig(dashboardId);

          if (!dashboard || !dashboard.projectId) {
            throw new NotFoundException("Dashboard not found");
          }

          /*
           * The widget and the variables as the public page draws them, as
           * the resource-list route reads them (issue #6315).
           */
          const drawnViewConfig: DashboardViewConfig =
            DashboardAPI.getDrawnViewConfig(dashboard);

          const widget: DashboardBaseComponent =
            DashboardAPI.selectPublicResourceWidget({
              drawnViewConfig: drawnViewConfig,
              config: PUBLIC_DASHBOARD_SLO_RESOURCE,
              requestedComponentId: req.body["componentId"],
            });

          /*
           * The viewer's toolbar selections, validated against the variables
           * the page draws exactly as the resource-list route validates them.
           * A pinned SLO chart never reads them; a chart that follows an SLO
           * variable reads only the variable it is bound to.
           */
          const variables: Array<DashboardVariable> =
            PublicDashboardResourceListPolicy.resolveDashboardVariableSelections(
              {
                variables: drawnViewConfig.variables,
                requestedVariables: req.body["variables"],
              },
            );

          const policy: PublicDashboardSloHistoryPolicyResult =
            PublicDashboardSloHistoryPolicy.build({
              widget,
              requestedAggregateBy: JSONFunctions.deserialize(
                req.body["aggregateBy"] as JSONObject,
              ),
              variables,
            });

          const serviceLevelObjectiveId: ObjectID =
            await DashboardAPI.resolvePublicSloWidgetTarget({
              projectId: dashboard.projectId,
              target: policy.target,
            });

          const responseBody: JSONObject =
            await DashboardReadCache.getOrQuery<JSONObject>({
              dashboardId,
              endpoint: "slo-history-aggregate",
              keyPayload: {
                projectId: dashboard.projectId,
                sloId: serviceLevelObjectiveId,
                metricName: policy.metricName,
                startDate: policy.startDate,
                endDate: policy.endDate,
                aggregationInterval: policy.aggregationInterval,
                timezone: policy.timezone,
                limit: policy.limit,
              },
              read: async (): Promise<JSONObject> => {
                const aggregateResult: AggregatedResult =
                  await SloHistoryService.aggregateBy({
                    /*
                     * Narrow the assertion to `query` alone. Everything else in
                     * this literal is typed against SloHistory — the column names
                     * below are `keyof SloHistory` — so asserting the whole object
                     * would turn off exactly the check that catches a typo or a
                     * renamed column at compile time instead of at runtime.
                     */
                    query: {
                      projectId: dashboard.projectId,
                      sloId: serviceLevelObjectiveId,
                      metricName: policy.metricName,
                      bucketStart: new InBetween<Date>(
                        policy.startDate,
                        policy.endDate,
                      ),
                    } as unknown as AggregateBy<SloHistory>["query"],
                    /*
                     * All three SLO series are instantaneous gauges, so averaging
                     * the raw buckets that fall inside one chart point is the only
                     * roll-up that means anything — same as the authenticated
                     * widget and the SLO detail page.
                     */
                    aggregationType: AggregationType.Avg,
                    aggregateColumnName: "value",
                    aggregationTimestampColumnName: "bucketStart",
                    aggregationInterval: policy.aggregationInterval,
                    timezone: policy.timezone,
                    startTimestamp: policy.startDate,
                    endTimestamp: policy.endDate,
                    // Oldest -> newest so the line renders left to right.
                    sort: {
                      bucketStart: SortOrder.Ascending,
                    },
                    limit: policy.limit,
                    skip: 0,
                    /*
                     * Run as root: authorization is already enforced by
                     * hasReadAccess above and the project scope is pinned in the
                     * query.
                     */
                    props: {
                      isRoot: true,
                    },
                  });

                return {
                  ...(aggregateResult as unknown as JSONObject),
                };
              },
            });

          return Response.sendJsonObjectResponse(req, res, responseBody);
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Public PromQL for the dashboard's Data Source widgets that read only
     * this project's metrics (issue #10226): a Chart, a Value, a Gauge or a
     * Table, drawn for a visitor nobody signed in.
     *
     * Nothing the caller sends is a query. The query is one stored in this
     * dashboard's widgets, named by the widget's id and its place among the
     * widget's queries; its variables are the dashboard's own, each pick
     * held to what its definition allows; the step and the result kind come
     * from the window and the widget; and the answer holds only what the
     * widget draws (PublicDashboardPromQLPolicy). It reads this dashboard's
     * project only, through the PromQL engine held to the authenticated
     * route's limits, and keeps a rate of its own per dashboard and visitor.
     * Access is the link's, decided before anything is read
     * (DashboardService.hasReadAccess, which asks decidePublicAccess).
     */
    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}${PUBLIC_DASHBOARD_PROMQL_QUERY_PATH}/:dashboardId`,
      publicDashboardPromQLRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = getPublicDashboardIdOrThrow(
            req.params["dashboardId"],
          );

          const accessResult: {
            hasReadAccess: boolean;
            error?: NotAuthenticatedException | ForbiddenException;
          } = await DashboardService.hasReadAccess({
            dashboardId,
            req,
          });

          if (!accessResult.hasReadAccess) {
            throw (
              accessResult.error ||
              new BadDataException("Access denied to this dashboard.")
            );
          }

          const dashboard: Dashboard | null =
            await DashboardAPI.readCachedDashboardViewConfig(dashboardId);

          if (!dashboard || !dashboard.projectId) {
            throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
          }

          /*
           * The widgets and the variables as the public page draws them:
           * the widget's stored queries, in the order the page names them,
           * and the toolbar's variables.
           */
          const plan: PublicDashboardPromQLPlan =
            PublicDashboardPromQLPolicy.plan({
              widgets: PublicDashboardViewConfig.getDrawnDataSourceWidgets(
                dashboard.dashboardViewConfig,
              ),
              variables: DashboardAPI.getDrawnViewConfig(dashboard).variables,
              body: req.body,
            });

          const requestedSort: unknown = req.body
            ? req.body[DASHBOARD_WIDGET_SORT_REQUEST_FIELD]
            : undefined;

          /*
           * This dashboard's project, every service its query matches - as
           * a metric chart saved without services reads them - by the
           * engine and the limits of the authenticated route.
           */
          const responseBody: JSONObject =
            await DashboardReadCache.getOrQuery<JSONObject>({
              dashboardId,
              endpoint: "promql-query",
              keyPayload: {
                projectId: dashboard.projectId,
                query: plan.queryText,
                resultKind: plan.resultKind,
                startDate: plan.startDate,
                endDate: plan.endDate,
                requestedSort,
              },
              read: async (): Promise<JSONObject> => {
                const answer: ProjectMetricsQueryAnswer =
                  await runPromQLOverProjectMetrics({
                    projectId: dashboard.projectId!,
                    serviceFilter: {},
                    query: plan.queryText,
                    resultKind: plan.resultKind,
                    startDate: plan.startDate,
                    endDate: plan.endDate,
                  });

                const shaped: ProjectMetricsQueryAnswer =
                  PublicDashboardPromQLPolicy.shapeAnswer({
                    plan,
                    answer,
                    requestedSort,
                  });

                return {
                  resultKind: shaped.resultKind,
                  result: shaped.result as unknown as JSONObject,
                };
              },
            });

          return Response.sendJsonObjectResponse(req, res, responseBody);
        } catch (err) {
          next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType()
        .getCrudApiPath()
        ?.toString()}/master-password/:dashboardId`,
      masterPasswordRateLimit,
      UserMiddleware.getPublicRouteUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const dashboardId: ObjectID = getPublicDashboardIdOrThrow(
            req.params["dashboardId"],
          );

          const password: unknown = req.body && req.body["password"];

          if (typeof password !== "string" || !password) {
            throw new BadDataException("Master password is required.");
          }

          const dashboard: Dashboard | null =
            await DashboardService.findOneById({
              id: dashboardId,
              select: {
                /*
                 * Everything the link's decision reads - whether it asks its
                 * visitors to sign in too (#10250), so a dashboard that does
                 * is never read as one the password opens.
                 */
                ...PUBLIC_DASHBOARD_ACCESS_SELECT,
                masterPasswordSalt: true,
              },
              props: {
                isRoot: true,
              },
            });

          /*
           * The public link's answer comes first (Utils/Dashboard/
           * PublicDashboardAccess): a dashboard it answers nobody for - one
           * shared only with its project, an archived one, one that does not
           * exist - has nothing to unlock and reads the same either way, and
           * a visitor its IP allowlist refuses tries no password.
           */
          const access: PublicDashboardAccessResult =
            await DashboardService.decidePublicAccess({
              dashboard,
              dashboardId,
              req,
            });

          if (!dashboard || access.access === PublicDashboardAccess.NotFound) {
            throw new NotFoundException(PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE);
          }

          if (access.access === PublicDashboardAccess.Forbidden) {
            throw access.error;
          }

          /*
           * Who can view it, by the rule the Sharing page shows and writes: a
           * dashboard that asks its visitors to sign in takes no password.
           */
          const accessState: DashboardAccessState = {
            isPublicDashboard: dashboard.isPublicDashboard,
            enableMasterPassword: dashboard.enableMasterPassword,
            hasMasterPassword: Boolean(dashboard.masterPassword),
            requireSignIn: dashboard.requireSignIn,
          };

          if (
            !isDashboardMasterPasswordRequired(accessState) ||
            isDashboardLockedWithoutPassword(accessState)
          ) {
            throw new BadDataException(
              "Master password has not been configured for this dashboard.",
            );
          }

          const isMasterPasswordValid: boolean =
            await DashboardService.verifyHashedColumnValue({
              item: dashboard,
              columnName: "masterPassword",
              plainValue: password,
            });

          if (!isMasterPasswordValid) {
            throw new BadDataException(
              DASHBOARD_MASTER_PASSWORD_INVALID_MESSAGE,
            );
          }

          CookieUtil.setDashboardMasterPasswordCookie({
            expressResponse: res,
            dashboardId,
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          next(err);
        }
      },
    );
  }

  /*
   * Build a compact machine-readable summary of the widgets on a dashboard
   * for the public overview endpoint. Derived entirely from the config the
   * public page draws (PublicDashboardViewConfig.getDrawnConfig, from what
   * /view-config already serves to public viewers) — this only lifts out
   * the human-meaningful fields (widget type, title, text, metric names).
   * Every widget is summarised as the page draws it, whatever shape it was
   * stored in, and a widget's metric names are the ones the public metric
   * routes serve for it: none for a widget that charts no metrics.
   */
  private static buildPublicComponentSummaries(
    drawnViewConfig: DashboardViewConfig,
  ): Array<JSONObject> {
    return drawnViewConfig.components.map(
      (component: DashboardBaseComponent): JSONObject => {
        const argumentsObject: Record<string, unknown> =
          PublicDashboardViewConfig.isSettingsObject(component.arguments)
            ? component.arguments
            : {};

        const getStringArgument: (key: string) => string | null = (
          key: string,
        ): string | null => {
          const value: unknown = argumentsObject[key];
          return typeof value === "string" && value.trim().length > 0
            ? value
            : null;
        };

        return {
          componentType:
            typeof component.componentType === "string"
              ? component.componentType
              : "",
          /*
           * Widgets do not agree on where the author's heading lives — each
           * one's settings form names its own argument (`chartTitle`,
           * `gaugeTitle`, `tableTitle`, the SLO widget's `widgetTitle`,
           * plain `title` elsewhere). Read every key that is actually a
           * heading today, so a summary is not blank for a widget that
           * plainly has a title on the page. A widget type added later with
           * yet another key needs adding here too.
           */
          title:
            getStringArgument("chartTitle") ||
            getStringArgument("gaugeTitle") ||
            getStringArgument("tableTitle") ||
            getStringArgument("widgetTitle") ||
            getStringArgument("title"),
          description: getStringArgument("chartDescription"),
          text: getStringArgument("text"),
          metricNames: isMetricComponentType(component.componentType)
            ? Array.from(
                DashboardAPI.collectDashboardMetricNames(argumentsObject),
              ).sort()
            : [],
        };
      },
    );
  }

  /*
   * A metric type as the public dashboard reads it: its name and unit, and
   * its counter semantics - so its formulas read a count with no point in a
   * step as 0 where the dashboard's own page does (MetricZeroFill). Null
   * where the catalog does not know them.
   */
  public static toPublicMetricType(metricType: MetricType): JSONObject {
    return {
      name: metricType.name || "",
      unit: metricType.unit || "",
      isMonotonic:
        typeof metricType.isMonotonic === "boolean"
          ? metricType.isMonotonic
          : null,
      aggregationTemporality: metricType.aggregationTemporality || null,
    };
  }

  /*
   * Collect every metric name in the settings of the widgets a public
   * dashboard's page draws that chart metrics (chart/value/gauge/table
   * widgets all carry their metric in a `metricName` field somewhere under
   * their query config). Used to build an allowlist for the public metric
   * endpoints so an anonymous viewer can only read the metrics this
   * dashboard was built to show. The services each is read for are
   * collected from the same settings through the same walk
   * (PublicDashboardMetricServices.getSavedServices).
   */
  private static collectDashboardMetricNames(
    metricWidgetSettings: unknown,
  ): Set<string> {
    const metricNames: Set<string> = new Set<string>();

    PublicDashboardViewConfig.forEachSettingsObject(
      metricWidgetSettings,
      (settings: Record<string, unknown>): void => {
        const metricName: unknown = settings["metricName"];

        if (typeof metricName === "string" && metricName.trim().length > 0) {
          metricNames.add(metricName);
        }
      },
    );

    return metricNames;
  }

  /*
   * Collect every OpenTelemetry attribute key the dashboard's variables
   * bind to (a `Telemetry Attribute` variable carries the key its dropdown
   * lists values for) - the variables its public page's toolbar draws, as
   * it reads them (PublicDashboardViewConfig.getDrawnConfig: a list written
   * as JSON text, a key written as a number). Used as the allowlist for the
   * public attribute-values endpoint, so an anonymous viewer can only read
   * the values behind this dashboard's own variable pickers and not every
   * attribute in the owning project - and as part of the metric filter
   * allowlist, since a pick is a filter on its key.
   */
  private static collectDashboardVariableAttributeKeys(
    variables: Array<DashboardVariable> | undefined,
  ): Set<string> {
    const attributeKeys: Set<string> = new Set<string>();

    for (const variable of variables || []) {
      if (
        !PublicDashboardViewConfig.isSettingsObject(variable) ||
        variable["type"] !== DashboardVariableType.TelemetryAttribute
      ) {
        continue;
      }

      const attributeKey: unknown = variable["attributeKey"];

      if (typeof attributeKey === "string" && attributeKey.trim().length > 0) {
        attributeKeys.add(attributeKey.trim());
      }
    }

    return attributeKeys;
  }

  /*
   * Collect every OpenTelemetry attribute key the metric widgets a public
   * dashboard's page draws group by — `groupByAttributeKeys` (chart / value
   * / gauge / legacy table queries) and `groupByAttributes` (the table
   * widget's richer per-key form). Used as the allowlist for the public
   * metric-aggregate endpoint, whose grouped results echo each group's key
   * values back to the caller.
   */
  private static collectDashboardGroupByAttributeKeys(
    metricWidgetSettings: unknown,
  ): Set<string> {
    const attributeKeys: Set<string> = new Set<string>();

    const addKey: (value: unknown) => void = (value: unknown): void => {
      if (typeof value === "string" && value.length > 0) {
        attributeKeys.add(value);
      }
    };

    PublicDashboardViewConfig.forEachSettingsObject(
      metricWidgetSettings,
      (settings: Record<string, unknown>): void => {
        const groupByAttributeKeys: unknown = settings["groupByAttributeKeys"];

        if (Array.isArray(groupByAttributeKeys)) {
          for (const key of groupByAttributeKeys) {
            addKey(key);
          }
        }

        const groupByAttributes: unknown = settings["groupByAttributes"];

        if (Array.isArray(groupByAttributes)) {
          for (const groupByAttribute of groupByAttributes) {
            if (PublicDashboardViewConfig.isSettingsObject(groupByAttribute)) {
              addKey(groupByAttribute["key"]);
            }
          }
        }
      },
    );

    return attributeKeys;
  }

  /*
   * Attribute keys a public metric aggregation may FILTER on.
   *
   * Two sources, and both are needed:
   *
   * - Keys the widgets themselves persist — `filterData.attributes` on a
   *   chart/value/gauge query, and the table widget's widget-level
   *   `attributeFilters`.
   * - Keys the dashboard's `Telemetry Attribute` variables bind to. The
   *   shipped templates store `filterData: { metricName, aggegationType }`
   *   and no attributes at all; the filter on e.g.
   *   `resource.k8s.cluster.name` only appears once the viewer picks a value
   *   and DashboardVariableInterpolation injects it at render time. An
   *   allowlist built from stored filters alone would refuse every real
   *   templated dashboard the moment its variable is used.
   *
   * Both as the public page draws them (getPublicMetricSources).
   */
  private static collectDashboardFilterAttributeKeys(
    metricSources: PublicDashboardMetricSources,
  ): Set<string> {
    const attributeKeys: Set<string> =
      DashboardAPI.collectDashboardVariableAttributeKeys(
        metricSources.variables,
      );

    const addKeysOf: (value: unknown) => void = (value: unknown): void => {
      if (!PublicDashboardViewConfig.isSettingsObject(value)) {
        return;
      }

      for (const key of PublicDashboardViewConfig.getSettingsKeys(value)) {
        if (key.length > 0) {
          attributeKeys.add(key);
        }
      }
    };

    PublicDashboardViewConfig.forEachSettingsObject(
      metricSources.metricWidgetSettings,
      (settings: Record<string, unknown>): void => {
        const filterData: unknown = settings["filterData"];

        if (PublicDashboardViewConfig.isSettingsObject(filterData)) {
          addKeysOf(filterData["attributes"]);
        }

        addKeysOf(settings["attributeFilters"]);
      },
    );

    return attributeKeys;
  }

  /*
   * Collect every model column the metric widgets a public dashboard's page
   * draws group by. Used as the allowlist for the public metric-aggregate
   * endpoint: grouping echoes the grouped column back in every result row,
   * so `groupBy: { attributes: true }` would hand an anonymous viewer the
   * entire attribute map of an allowlisted metric.
   */
  private static collectDashboardGroupByColumns(
    metricWidgetSettings: unknown,
  ): Set<string> {
    const groupByColumns: Set<string> = new Set<string>();

    PublicDashboardViewConfig.forEachSettingsObject(
      metricWidgetSettings,
      (settings: Record<string, unknown>): void => {
        const groupBy: unknown = settings["groupBy"];

        if (!PublicDashboardViewConfig.isSettingsObject(groupBy)) {
          return;
        }

        for (const column of PublicDashboardViewConfig.getSettingsKeys(
          groupBy,
        )) {
          if (groupBy[column]) {
            groupByColumns.add(column);
          }
        }
      },
    );

    return groupByColumns;
  }

  /*
   * The config a public dashboard's page draws (issue #6297): what
   * /view-config serves, read as the page reads it, with every widget found
   * in every shape it can be stored in - as JSON text, in the
   * DashboardComponent envelope (its value an object or text), in a widget
   * list written as text, with its arguments written as text - and
   * deserialized, every variable read as its toolbar reads it. Every public
   * route that serves what the page draws reads this - the metric routes,
   * /attribute-values and /overview, and the routes that serve one list or
   * SLO widget (issue #6315) - so they answer exactly what the page can ask:
   * a widget it draws in any shape, and nothing it does not draw.
   */
  private static getDrawnViewConfig(dashboard: Dashboard): DashboardViewConfig {
    return PublicDashboardViewConfig.getDrawnConfig(
      dashboard.dashboardViewConfig,
    );
  }

  /*
   * What the public page reads metrics with, from the config it draws: the
   * settings of each widget it draws that charts metrics, and the variables
   * its toolbar draws. Every public metric allowlist - metric names,
   * grouping keys and columns, filter keys, saved services - reads these,
   * and only these, so they move in step.
   */
  private static getPublicMetricSources(
    drawnViewConfig: DashboardViewConfig,
  ): PublicDashboardMetricSources {
    return {
      metricWidgetSettings:
        PublicDashboardViewConfig.getMetricWidgetSettings(drawnViewConfig),
      variables: drawnViewConfig.variables || [],
    };
  }

  /*
   * Select the exact widget whose policy will be executed, from the config
   * the public page draws (getDrawnViewConfig): the widget of a type this
   * resource serves that the page draws under the id it asks with. Only the
   * page's own widget list is read - recursively scanning widget arguments
   * would let a nested object carrying a `componentType` masquerade as a
   * widget and become an authorization input.
   *
   * Every widget is found in every shape it can be stored in, under the id
   * the page draws it under - one derived for a widget stored without an id,
   * or with one an earlier widget already has - and comes as the page draws
   * it: deserialized, with an `arguments` object. Those are its stored
   * settings whether they were stored as an object or as JSON text, and none
   * - its defaults, as the page draws it, signed in and public alike - for a
   * widget saved without any, or with text that says none (issues #4571,
   * #6297, #6315). A Data Source widget is not in that list at all, and a
   * type is matched exactly, so a type the page does not draw is not served.
   *
   * A legacy caller may omit componentId only when there is exactly one
   * matching widget, so two differently-filtered widgets are never conflated.
   */
  private static selectPublicResourceWidget(data: {
    drawnViewConfig: DashboardViewConfig;
    config: PublicDashboardResourceConfig;
    requestedComponentId: unknown;
  }): DashboardBaseComponent {
    const matchingWidgets: Array<DashboardBaseComponent> =
      data.drawnViewConfig.components.filter(
        (widget: DashboardBaseComponent): boolean => {
          const componentType: unknown = widget.componentType;

          return (
            typeof componentType === "string" &&
            Object.prototype.hasOwnProperty.call(
              data.config.widgets,
              componentType,
            )
          );
        },
      );

    if (matchingWidgets.length === 0) {
      throw new BadDataException(
        "This resource is not part of this dashboard.",
      );
    }

    if (
      data.requestedComponentId === undefined ||
      data.requestedComponentId === null
    ) {
      if (matchingWidgets.length === 1) {
        return matchingWidgets[0] as DashboardBaseComponent;
      }

      throw new BadDataException(
        "A componentId is required to read this resource from this dashboard.",
      );
    }

    if (typeof data.requestedComponentId !== "string") {
      throw new BadDataException("componentId must be a string UUID.");
    }

    ObjectID.validateUUID(data.requestedComponentId);

    const selectedWidget: DashboardBaseComponent | undefined =
      matchingWidgets.find((widget: DashboardBaseComponent): boolean => {
        return widget.componentId.toString() === data.requestedComponentId;
      });

    if (!selectedWidget) {
      throw new BadDataException(
        "This resource is not part of this dashboard.",
      );
    }

    return selectedWidget;
  }

  /*
   * The one SLO id a public SLO chart may aggregate.
   *
   * A pinned widget already names it. A widget that follows an SLO variable
   * names an SLO by NAME, so the name is resolved to an id here — inside the
   * dashboard's own project, among ACTIVE objectives only, by exact match —
   * with the same two-row read the resource-list route uses: no match and a
   * shared name both refuse, rather than aggregating some other objective's
   * history under the one the viewer picked.
   */
  private static async resolvePublicSloWidgetTarget(data: {
    projectId: ObjectID;
    target: PublicDashboardSloWidgetTarget;
  }): Promise<ObjectID> {
    if (data.target.kind === PublicDashboardSloWidgetTargetKind.Pinned) {
      return data.target.serviceLevelObjectiveId;
    }

    const matches: Array<ServiceLevelObjective> =
      await ServiceLevelObjectiveService.findBy({
        query: {
          projectId: data.projectId,
          name: data.target.serviceLevelObjectiveName,
          isArchived: false,
        },
        select: {
          _id: true,
        },
        limit: SLO_WIDGET_NAME_MATCH_LIMIT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (matches.length > 1) {
      throw new BadDataException(
        "More than one Service Level Objective has this name.",
      );
    }

    const matchedId: ObjectID | null = matches[0]?.id || null;

    if (!matchedId) {
      throw new NotFoundException(
        "No active Service Level Objective has this name.",
      );
    }

    return matchedId;
  }

  /*
   * Shared handler for the public resource-list endpoint. Loads the
   * dashboard, enforces read access, checks the resource is one this
   * dashboard's widgets actually render, pins the query to the dashboard's
   * project and to those widgets' kinds, and lists the resource using the
   * registry's FIXED select.
   */
  private static async servePublicResourceList(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    config: PublicDashboardResourceConfig;
  }): Promise<void> {
    const { req, res, config } = data;

    const dashboardId: ObjectID = new ObjectID(
      req.params["dashboardId"] as string,
    );

    const accessResult: {
      hasReadAccess: boolean;
      error?: NotAuthenticatedException | ForbiddenException;
    } = await DashboardService.hasReadAccess({ dashboardId, req });

    if (!accessResult.hasReadAccess) {
      throw (
        accessResult.error ||
        new BadDataException("Access denied to this dashboard.")
      );
    }

    const dashboard: Dashboard | null =
      await DashboardAPI.readCachedDashboardViewConfig(dashboardId);

    if (!dashboard || !dashboard.projectId) {
      throw new NotFoundException("Dashboard not found");
    }

    /*
     * The widget and the variables as the public page draws them: the widget
     * lists with the settings, and the variables apply with the meaning, it
     * is drawn with, in whatever shape they were stored (issue #6315).
     */
    const drawnViewConfig: DashboardViewConfig =
      DashboardAPI.getDrawnViewConfig(dashboard);

    const widget: DashboardBaseComponent =
      DashboardAPI.selectPublicResourceWidget({
        drawnViewConfig: drawnViewConfig,
        config,
        requestedComponentId: req.body ? req.body["componentId"] : undefined,
      });

    const requestedQuery: JSONObject =
      req.body && req.body["query"]
        ? (JSONFunctions.deserialize(
            req.body["query"] as JSONObject,
          ) as JSONObject)
        : {};

    const policy: PublicDashboardResourceListPolicyResult =
      PublicDashboardResourceListPolicy.build({
        widget: widget as unknown as JSONObject,
        variables: drawnViewConfig.variables,
        requestedVariables: req.body ? req.body["variables"] : undefined,
        requestedQuery,
        /*
         * A viewer's sort from a header click: the policy takes it only
         * when it names one of the widget's own sortable columns.
         */
        requestedSort: req.body
          ? req.body[DASHBOARD_WIDGET_SORT_REQUEST_FIELD]
          : undefined,
      });

    const requestedResourceType: string = req.params["resourceType"] as string;

    if (policy.resourceType !== requestedResourceType) {
      throw new BadDataException(
        "This resource is not part of this dashboard.",
      );
    }

    let query: JSONObject = {
      ...policy.query,
    };

    /*
     * IncidentService and AlertService normally apply privacy in their
     * onBeforeFind hooks. The root read below intentionally bypasses those
     * hooks' user context, so apply the anonymous form explicitly first:
     * public dashboards may show public rows, never private tenant rows.
     */
    if (requestedResourceType === "incident") {
      query = applyIncidentSelfPrivacyFilter(query, {});
    } else if (requestedResourceType === "alert") {
      query = applyAlertSelfPrivacyFilter(query, {});
    }

    /*
     * An incident or alert list kept to Unresolved, Resolved or
     * Acknowledged: the project's own states say which those are
     * (Common/Utils/ResolvedState, Common/Utils/AcknowledgedState) - a state
     * placed after Resolved is resolved too, one placed between Acknowledged
     * and Resolved acknowledged. Within any states the list already names.
     */
    if (
      policy.resolvedStateFilter &&
      dashboard.projectId &&
      (requestedResourceType === "incident" ||
        requestedResourceType === "alert")
    ) {
      query = await DashboardAPI.applyResolvedStateFilter({
        query: query,
        resourceType: requestedResourceType,
        filter: policy.resolvedStateFilter,
        projectId: dashboard.projectId,
      });
    }

    /*
     * Project scope is the final query invariant. Neither the request nor a
     * future policy builder may redirect this root read to another project.
     * Resource kind, where applicable, comes solely from the selected
     * widget's policy query.
     */
    query["projectId"] = dashboard.projectId;

    /*
     * One read for most orders. A status the database cannot order by its
     * meaning (a pod's phase, a storage component's status) is read rank by
     * rank, worst first, each read the same query narrowed to its rank,
     * until the list has its rows (DashboardWidgetSorts). Every read keeps
     * the project scope set above.
     */
    const steps: Array<DashboardWidgetListReadStep> = policy.sortChoice
      ? getDashboardWidgetListReadSteps({
          componentType: widget.componentType,
          choice: policy.sortChoice,
          query,
        })
      : [{ query, sort: policy.sort }];

    const sampleModel: BaseModel | AnalyticsDataModel = new config.modelType();
    const isDatabaseModel: boolean = sampleModel instanceof BaseModel;

    const list: Array<BaseModel | AnalyticsDataModel> =
      await DashboardReadCache.getOrQuery<
        Array<BaseModel | AnalyticsDataModel>
      >({
        dashboardId,
        endpoint: `resource-list:${requestedResourceType}`,
        keyPayload: {
          projectId: dashboard.projectId,
          steps,
          select: policy.select,
          limit: policy.limit,
        },
        read: (): Promise<Array<BaseModel | AnalyticsDataModel>> => {
          return readDashboardWidgetListInSteps<BaseModel | AnalyticsDataModel>(
            {
              steps,
              limit: policy.limit,
              read: (
                step: DashboardWidgetListReadStep,
                limit: number,
              ): Promise<Array<BaseModel | AnalyticsDataModel>> => {
                return config.service.findBy({
                  query: { ...step.query, projectId: dashboard.projectId },
                  select: policy.select,
                  sort: step.sort,
                  limit: limit,
                  skip: 0,
                  props: {
                    isRoot: true,
                  },
                });
              },
            },
          );
        },
        toRedis: (items: Array<BaseModel | AnalyticsDataModel>): JSONArray => {
          return isDatabaseModel
            ? BaseModel.toJSONArray(
                items as Array<BaseModel>,
                config.modelType as DatabaseBaseModelType,
              )
            : AnalyticsDataModel.toJSONArray(
                items as Array<AnalyticsDataModel>,
                config.modelType as AnalyticsBaseModelType,
              );
        },
        fromRedis: (raw: unknown): Array<BaseModel | AnalyticsDataModel> => {
          if (!Array.isArray(raw)) {
            throw new BadDataException("Invalid cached resource list.");
          }
          return isDatabaseModel
            ? (BaseModel.fromJSONArray(
                raw as JSONArray,
                config.modelType as DatabaseBaseModelType,
              ) as Array<BaseModel>)
            : (AnalyticsDataModel.fromJSONArray(
                raw as JSONArray,
                config.modelType as AnalyticsBaseModelType,
              ) as Array<AnalyticsDataModel>);
        },
      });

    return Response.sendEntityArrayResponse(
      req,
      res,
      list,
      new PositiveNumber(list.length),
      config.modelType,
    );
  }

  /*
   * Keeps an incident or alert list to the project's unresolved, resolved or
   * acknowledged (but not resolved) states: its current state id among them
   * - and among the states the list names already, when it names some.
   */
  private static async applyResolvedStateFilter(data: {
    query: JSONObject;
    resourceType: "incident" | "alert";
    filter: PublicDashboardResolvedStateFilter;
    projectId: ObjectID;
  }): Promise<JSONObject> {
    const stateColumn: string =
      data.resourceType === "incident"
        ? "currentIncidentStateId"
        : "currentAlertStateId";

    let stateIds: Array<ObjectID> = [];

    if (data.resourceType === "incident") {
      if (data.filter === "acknowledged") {
        stateIds =
          await IncidentStateService.getAcknowledgedUnresolvedIncidentStateIds(
            data.projectId,
          );
      } else {
        stateIds =
          data.filter === "unresolved"
            ? await IncidentStateService.getUnresolvedIncidentStateIds(
                data.projectId,
              )
            : await IncidentStateService.getResolvedIncidentStateIds(
                data.projectId,
              );
      }
    } else if (data.filter === "acknowledged") {
      stateIds = await AlertStateService.getAcknowledgedUnresolvedAlertStateIds(
        data.projectId,
      );
    } else {
      stateIds =
        data.filter === "unresolved"
          ? await AlertStateService.getUnresolvedAlertStateIds(data.projectId)
          : await AlertStateService.getResolvedAlertStateIds(data.projectId);
    }

    let allowed: Array<string> = stateIds.map((stateId: ObjectID): string => {
      return stateId.toString();
    });

    const named: unknown = data.query[stateColumn];

    if (named instanceof Includes) {
      const namedIds: Array<string> = named.values.map(
        (value: unknown): string => {
          return String(value).toLowerCase();
        },
      );

      allowed = allowed.filter((stateId: string): boolean => {
        return namedIds.includes(stateId.toLowerCase());
      });
    }

    return {
      ...data.query,
      [stateColumn]: new Includes(allowed),
    };
  }

  /*
   * An image as an answer names it for the app that asks for the images by
   * their routes (#12479): its file's id, or null for an image the
   * dashboard does not have. The caller holds the file to the dashboard's
   * project first (FileOwnership.keepProjectFile), as for its bytes.
   */
  private static getFileId(file: File | undefined): string | null {
    const id: string = file?._id ? file._id.toString() : "";

    return id || null;
  }

  private static getFileAsBase64JSONObject(
    file: any,
  ): { file: string; fileType: string } | null {
    if (!file || !file.file) {
      return null;
    }

    let base64: string;
    const fileBuffer: any = file.file;

    if (Buffer.isBuffer(fileBuffer)) {
      base64 = fileBuffer.toString("base64");
    } else if (
      fileBuffer &&
      typeof fileBuffer === "object" &&
      fileBuffer.value &&
      fileBuffer.value.data
    ) {
      base64 = Buffer.from(fileBuffer.value.data).toString("base64");
    } else if (typeof fileBuffer === "string") {
      base64 = fileBuffer;
    } else {
      return null;
    }

    return {
      file: base64,
      fileType: (file.fileType as string) || "image/png",
    };
  }
}
