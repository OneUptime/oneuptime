import {
  Host,
  HttpProtocol,
  GoogleTagManagerEnabled,
} from "Common/Server/EnvironmentConfig";
import { ViewsPath } from "../Utils/Config";
import ResourceUtil, { ModelDocumentation } from "../Utils/Resources";
import DataTypeUtil, { DataTypeDocumentation } from "../Utils/DataTypes";
import {
  ReferencePageRenderContext,
  buildPageRenderContext,
} from "../Utils/RenderContext";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";

const Resources: Array<ModelDocumentation> = ResourceUtil.getResources();
const DataTypes: Array<DataTypeDocumentation> = DataTypeUtil.getDataTypes();

export interface MasterAdminApiDocumentation {
  // Path relative to the /api/admin/health mount point.
  path: string;
  /*
   * Suffix of the `pages.masterAdminApis.<endpoint>Desc` translation key that
   * describes this endpoint.
   */
  key: string;
  /*
   * True when the handler answers 402 (PaymentRequiredException) unless this
   * is the OneUptime Enterprise Edition with a license that includes instance
   * health - the EnterpriseEdition.assertFeatureAvailable(InstanceHealth) gate
   * in App/API/AdminHealth.ts. /migrations and /support-bundle are deliberately
   * available on every edition so Community operators can debug an upgrade and
   * raise a support request, and so are /clickhouse-capacity and
   * /instance-health-logs: ClickHouse capacity alerts and automatic pruning are
   * Community features, and the instance log is their audit trail. So is
   * /doctor (#6826): a self-hoster who cannot tell why their server is broken
   * needs the answer, not an upsell - and /findings-history, its record of
   * what needed attention and when (#12786).
   */
  isEnterpriseEdition: boolean;
}

/*
 * The master-admin health endpoints that accept the instance master API key —
 * i.e. every route in App/API/AdminHealth.ts guarded by
 * MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware.
 *
 * The read/write query console routes (POST /query/postgres, /query/clickhouse,
 * /query/redis) are deliberately absent: they stay on the JWT-only middleware so
 * a leaked static key cannot execute arbitrary queries headlessly. So is
 * POST /doctor, which takes the cluster key instead, for `npm run doctor` and
 * diagnose.sh on the server itself.
 */
export const MasterAdminApis: Array<MasterAdminApiDocumentation> = [
  { path: "/overview", key: "overview", isEnterpriseEdition: true },
  // What needs attention: the list the OneUptime Health page starts with.
  { path: "/doctor", key: "doctor", isEnterpriseEdition: false },
  // What needed attention, and when (#12786): every edition.
  {
    path: "/findings-history",
    key: "findingsHistory",
    isEnterpriseEdition: false,
  },
  { path: "/queues", key: "queues", isEnterpriseEdition: true },
  {
    path: "/queues/{queueName}/failed-jobs",
    key: "failedJobs",
    isEnterpriseEdition: true,
  },
  {
    path: "/clickhouse-capacity",
    key: "clickhouseCapacity",
    isEnterpriseEdition: false,
  },
  {
    path: "/clickhouse-cluster",
    key: "clickhouseCluster",
    isEnterpriseEdition: true,
  },
  {
    path: "/clickhouse-telemetry-ingestion",
    key: "clickhouseTelemetryIngestion",
    isEnterpriseEdition: true,
  },
  {
    path: "/clickhouse-telemetry-ingestion-by-project",
    key: "clickhouseTelemetryIngestionByProject",
    isEnterpriseEdition: true,
  },
  {
    path: "/postgres-cluster",
    key: "postgresCluster",
    isEnterpriseEdition: true,
  },
  { path: "/redis", key: "redis", isEnterpriseEdition: true },
  {
    path: "/instance-health-logs",
    key: "instanceHealthLogs",
    isEnterpriseEdition: false,
  },
  // Every edition too (#12830): the support bundle carries the same logs.
  { path: "/logs", key: "logs", isEnterpriseEdition: false },
  { path: "/migrations", key: "migrations", isEnterpriseEdition: false },
  { path: "/support-bundle", key: "supportBundle", isEnterpriseEdition: false },
];

export default class ServiceHandler {
  public static async executeResponse(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    const ctx: ReferencePageRenderContext = await buildPageRenderContext(req);

    const pageData: Dictionary<unknown> = {
      hostUrl: new URL(HttpProtocol, Host).toString(),
      basePath: "/api/admin/health",
      endpoints: MasterAdminApis,
    };

    res.status(200);

    return res.render(`${ViewsPath}/pages/index`, {
      page: "master-admin-apis",
      resources: Resources,
      dataTypes: DataTypes,
      pageTitle: ctx.t("pages.masterAdminApis.metaTitle"),
      enableGoogleTagManager: GoogleTagManagerEnabled,
      pageDescription: ctx.t("pages.masterAdminApis.metaDescription"),
      pageData: pageData,
      ...ctx,
    });
  }
}
