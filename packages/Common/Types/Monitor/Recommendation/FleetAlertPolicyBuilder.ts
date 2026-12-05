import Monitor from "../../../Models/DatabaseModels/Monitor";
import Label from "../../../Models/DatabaseModels/Label";
import { CloudProvider } from "../../Cloud/CloudPlatform";
import {
  AWS_CLOUDWATCH_DIMENSION_PREFIX,
  AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE,
  AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE,
  CLOUD_ACCOUNT_ID_ATTRIBUTE,
  CLOUD_REGION_ATTRIBUTE,
  GCP_RESOURCE_TYPE_ATTRIBUTE,
} from "../../Cloud/CloudMonitoredResource";
import { getNumbersTakenNameData } from "../../Database/RequiredUniqueNames";
import Dictionary from "../../Dictionary";
import { JSONObject } from "../../JSON";
import MetricQueryConfigData from "../../Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../../Metrics/MetricsViewConfig";
import ObjectID from "../../ObjectID";
import type { CloudAlertTemplate } from "../CloudAlertTemplates";
// Each type's scope attribute, without that type's templates (#12734).
import {
  DATABASE_SERVER_ID_SCOPE_ATTRIBUTE,
  KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE,
  OPENSTACK_CLOUD_LOG_ATTRIBUTE,
  PROXMOX_CLUSTER_NAME_LOG_ATTRIBUTE,
  STORAGE_ARRAY_NAME_LOG_ATTRIBUTE,
  XCP_NG_POOL_ID_LOG_ATTRIBUTE,
} from "../AlertScopeAttributes";
import MonitorCriteriaInstance from "../MonitorCriteriaInstance";
import MonitorStep from "../MonitorStep";
import MonitorSteps from "../MonitorSteps";
import MonitorType from "../MonitorType";
import {
  INFRA_FLEET_STEP_META,
  InfraFleetStepMeta,
  isFleetScopedInfrastructureStepData,
} from "../FleetMonitorScope";
import MonitorRecommendationCreateUtil, {
  MonitorRecommendationCreatePlanItem,
} from "./MonitorRecommendationCreateUtil";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationNotificationSettings,
  MonitorRecommendationResourceType,
  buildRecommendationId,
} from "./MonitorRecommendationTypes";
import MonitorRecommendationUtil, {
  MonitorRecommendationFingerprint,
} from "./MonitorRecommendationUtil";
import RecommendationType from "../../Recommendation/RecommendationType";

/*
 * FLEET-SCOPED INFRASTRUCTURE ALERT POLICIES (#11672).
 *
 * Protecting 50 hosts with 10 single-resource alert templates used to create
 * 500 separate Monitor rows — and host #51 still had zero coverage until an
 * operator opened its Recommendations tab and created 10 more rows by hand.
 *
 * A fleet-scoped monitor leaves its single-resource identifier empty and
 * prepends the resource's fleet identity attribute to every metric query's
 * `groupByAttributeKeys` (or log query's `groupByAttributes`):
 *
 *   - ONE Monitor row evaluates all matching resources in the project;
 *   - each breaching entity (host, cluster, container host, database, cloud
 *     resource) gets its own per-series alert / incident with SeriesLabelDisplay
 *     and SeriesResourceLinker attaching the exact affected resource;
 *   - newly connected hosts / clusters / databases #51+ are covered
 *     automatically on their very first metric batch with zero extra monitors;
 *   - optional scope filters (e.g. `env: prod` or a cloud account id) narrow
 *     the fleet without falling back to per-resource Monitor rows.
 *
 * Pure and isomorphic: shared by MonitorStep validation, the TelemetryMonitor
 * worker, recommendation coverage checks, and the Dashboard UI.
 */

export enum MonitorRecommendationScope {
  SingleResource = "SingleResource",
  Fleet = "Fleet",
}

export interface FleetScopeDefinition {
  resourceType: MonitorRecommendationResourceType;
  /*
   * Primary monitor type for fleet-scoped metric templates of this resource
   * type (e.g. MonitorType.Host for Host, MonitorType.Metrics for DatabaseServer).
   */
  monitorType: MonitorType;
  // Prefix used in fleet monitor names, e.g. "All Hosts - High CPU Utilization".
  fleetLabel: string;
  // Plural noun for UI copy, e.g. "hosts", "Kubernetes clusters".
  pluralResourceLabel: string;
  /*
   * ClickHouse metric attribute identifying one resource in the fleet.
   * Prepended to every query's `groupByAttributeKeys`.
   */
  fleetGroupByKey: string;
  /*
   * Additional display-only identity keys prepended alongside fleetGroupByKey
   * on non-absence alerts (e.g. `oneuptime.database.server.name` beside
   * `oneuptime.database.server.id` so alert titles name the database).
   */
  displayGroupByKeys?: Array<string> | undefined;
  /*
   * Any group-by key that satisfies fleet-scoped validation for this monitor
   * type (covers canonical and alternate spellings a user or API caller may
   * supply).
   */
  acceptedFleetGroupByKeys: Array<string>;
  /*
   * Log attribute that identifies one resource in the fleet for resource types
   * that also ship Logs templates (Kubernetes events, Proxmox notifications,
   * XCP-ng events, OpenStack logs, Storage Array logs).
   */
  logFleetAttributeKey?: string | undefined;
  /*
   * Curated 3-5 baseline templates enabled by default when connecting a
   * resource or turning on the project's baseline alert pack.
   */
  baselineTemplateIds: Array<string>;
}

const FLEET_SCOPE_DEFINITIONS: ReadonlyArray<FleetScopeDefinition> = [
  {
    resourceType: MonitorRecommendationResourceType.Host,
    monitorType: MonitorType.Host,
    fleetLabel: "All Hosts",
    pluralResourceLabel: "hosts",
    fleetGroupByKey: "resource.host.name",
    acceptedFleetGroupByKeys: [
      "resource.host.name",
      "host.name",
      "oneuptime.host.name",
      "resource.oneuptime.host.name",
    ],
    baselineTemplateIds: [
      "host-stopped-reporting",
      "host-high-filesystem",
      "host-high-cpu",
      "host-high-memory",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.Kubernetes,
    monitorType: MonitorType.Kubernetes,
    fleetLabel: "All Kubernetes Clusters",
    pluralResourceLabel: "Kubernetes clusters",
    fleetGroupByKey: "resource.k8s.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.k8s.cluster.name",
      "k8s.cluster.name",
      "oneuptime.kubernetes.cluster.name",
      "resource.oneuptime.kubernetes.cluster.name",
    ],
    logFleetAttributeKey: KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE,
    baselineTemplateIds: [
      "k8s-cluster-stopped-reporting",
      "k8s-node-not-ready",
      "k8s-crashloopbackoff",
      "k8s-high-disk-usage",
      "k8s-deployment-replica-mismatch",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.Docker,
    monitorType: MonitorType.Docker,
    fleetLabel: "All Docker Hosts",
    pluralResourceLabel: "Docker hosts",
    fleetGroupByKey: "oneuptime.docker.host.name",
    acceptedFleetGroupByKeys: [
      "oneuptime.docker.host.name",
      "resource.oneuptime.docker.host.name",
      "resource.host.name",
      "host.name",
    ],
    baselineTemplateIds: [
      "docker-host-stopped-reporting",
      "docker-restart-loop",
      "docker-high-cpu",
      "docker-high-memory",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.Podman,
    monitorType: MonitorType.Podman,
    fleetLabel: "All Podman Hosts",
    pluralResourceLabel: "Podman hosts",
    fleetGroupByKey: "oneuptime.podman.host.name",
    acceptedFleetGroupByKeys: [
      "oneuptime.podman.host.name",
      "resource.oneuptime.podman.host.name",
      "resource.host.name",
      "host.name",
    ],
    baselineTemplateIds: [
      "podman-host-stopped-reporting",
      "podman-restart-loop",
      "podman-high-cpu",
      "podman-high-memory",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.DockerSwarm,
    monitorType: MonitorType.DockerSwarm,
    fleetLabel: "All Docker Swarm Clusters",
    pluralResourceLabel: "Docker Swarm clusters",
    fleetGroupByKey: "resource.docker.swarm.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.docker.swarm.cluster.name",
      "docker.swarm.cluster.name",
    ],
    baselineTemplateIds: [
      "docker-swarm-cluster-stopped-reporting",
      "docker-swarm-node-not-ready",
      "docker-swarm-service-replicas-mismatch",
      "docker-swarm-high-cpu",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.Proxmox,
    monitorType: MonitorType.Proxmox,
    fleetLabel: "All Proxmox Clusters",
    pluralResourceLabel: "Proxmox clusters",
    fleetGroupByKey: "resource.proxmox.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.proxmox.cluster.name",
      "proxmox.cluster.name",
    ],
    logFleetAttributeKey: PROXMOX_CLUSTER_NAME_LOG_ATTRIBUTE,
    baselineTemplateIds: [
      "pve-cluster-stopped-reporting",
      "pve-node-offline",
      "pve-storage-near-full",
      "pve-node-high-cpu",
      "pve-node-high-memory",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.VMware,
    monitorType: MonitorType.VMware,
    fleetLabel: "All VMware vCenters",
    pluralResourceLabel: "VMware vCenters",
    fleetGroupByKey: "resource.vmware.vcenter.name",
    acceptedFleetGroupByKeys: [
      "resource.vmware.vcenter.name",
      "vmware.vcenter.name",
    ],
    baselineTemplateIds: [
      "vmware-vcenter-stopped-reporting",
      "vmware-datastore-capacity-critical",
      "vmware-host-cpu-saturation",
      "vmware-host-memory-saturation",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.XcpNg,
    monitorType: MonitorType.XcpNg,
    fleetLabel: "All XCP-ng Pools",
    pluralResourceLabel: "XCP-ng pools",
    fleetGroupByKey: "resource.xcp_ng.pool.id",
    acceptedFleetGroupByKeys: ["resource.xcp_ng.pool.id", "xcp_ng.pool.id"],
    logFleetAttributeKey: XCP_NG_POOL_ID_LOG_ATTRIBUTE,
    baselineTemplateIds: [
      "xcp-ng-pool-disconnected",
      "xcp-ng-host-offline",
      "xcp-ng-sr-near-full",
      "xcp-ng-host-high-cpu",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.OpenStack,
    monitorType: MonitorType.OpenStack,
    fleetLabel: "All OpenStack Clouds",
    pluralResourceLabel: "OpenStack clouds",
    fleetGroupByKey: "resource.openstack.cloud.name",
    acceptedFleetGroupByKeys: [
      "resource.openstack.cloud.name",
      "openstack.cloud.name",
    ],
    logFleetAttributeKey: OPENSTACK_CLOUD_LOG_ATTRIBUTE,
    baselineTemplateIds: [
      "openstack-cloud-stopped-reporting",
      "openstack-identity-api-down",
      "openstack-compute-api-down",
      "openstack-compute-service-down",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.Ceph,
    monitorType: MonitorType.Ceph,
    fleetLabel: "All Ceph Clusters",
    pluralResourceLabel: "Ceph clusters",
    fleetGroupByKey: "resource.ceph.cluster.name",
    acceptedFleetGroupByKeys: [
      "resource.ceph.cluster.name",
      "ceph.cluster.name",
    ],
    baselineTemplateIds: [
      "ceph-cluster-stopped-reporting",
      "ceph-health-error",
      "ceph-osd-down",
      "ceph-cluster-near-full",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.StorageArray,
    monitorType: MonitorType.StorageArray,
    fleetLabel: "All Storage Arrays",
    pluralResourceLabel: "storage arrays",
    fleetGroupByKey: "resource.storage.array.name",
    acceptedFleetGroupByKeys: [
      "resource.storage.array.name",
      "storage.array.name",
    ],
    logFleetAttributeKey: STORAGE_ARRAY_NAME_LOG_ATTRIBUTE,
    baselineTemplateIds: [],
  },
  {
    resourceType: MonitorRecommendationResourceType.IoTDevice,
    monitorType: MonitorType.IoTDevice,
    fleetLabel: "All IoT Fleets",
    pluralResourceLabel: "IoT fleets",
    fleetGroupByKey: "resource.iot.fleet.name",
    acceptedFleetGroupByKeys: ["resource.iot.fleet.name", "iot.fleet.name"],
    baselineTemplateIds: [],
  },
  {
    resourceType: MonitorRecommendationResourceType.DatabaseServer,
    monitorType: MonitorType.Metrics,
    fleetLabel: "All Databases",
    pluralResourceLabel: "databases",
    fleetGroupByKey: DATABASE_SERVER_ID_SCOPE_ATTRIBUTE,
    displayGroupByKeys: ["oneuptime.database.server.name"],
    acceptedFleetGroupByKeys: [
      DATABASE_SERVER_ID_SCOPE_ATTRIBUTE,
      `resource.${DATABASE_SERVER_ID_SCOPE_ATTRIBUTE}`,
    ],
    baselineTemplateIds: [
      "database-postgresql-engine-metrics-stopped",
      "database-postgresql-connections-high",
      "database-postgresql-connections-exhausted",
      "database-postgresql-long-running-transaction",
      "database-mysql-engine-metrics-stopped",
      "database-mysql-connections-high",
      "database-mysql-threads-running-high",
      "database-redis-engine-metrics-stopped",
      "database-redis-memory-near-maxmemory",
      "database-redis-clients-high",
      "database-mongodb-engine-metrics-stopped",
      "database-mongodb-connections-exhausted",
      "database-sqlserver-engine-metrics-stopped",
      "database-sqlserver-sessions-blocked",
      "database-sqlserver-memory-grants-pending",
      "database-oracle-engine-metrics-stopped",
      "database-oracle-tablespace-nearly-full",
      "database-elasticsearch-engine-metrics-stopped",
      "database-elasticsearch-cluster-red",
    ],
  },
  {
    resourceType: MonitorRecommendationResourceType.CloudResource,
    monitorType: MonitorType.Metrics,
    fleetLabel: "All Cloud Resources",
    pluralResourceLabel: "cloud resources",
    fleetGroupByKey: CLOUD_ACCOUNT_ID_ATTRIBUTE,
    acceptedFleetGroupByKeys: [
      CLOUD_ACCOUNT_ID_ATTRIBUTE,
      AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE,
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}InstanceId`,
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}DBInstanceIdentifier`,
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}FunctionName`,
    ],
    baselineTemplateIds: [],
  },
];

const FLEET_SCOPE_BY_RESOURCE_TYPE: Map<
  MonitorRecommendationResourceType,
  FleetScopeDefinition
> = new Map(
  FLEET_SCOPE_DEFINITIONS.map(
    (
      definition: FleetScopeDefinition,
    ): [MonitorRecommendationResourceType, FleetScopeDefinition] => {
      return [definition.resourceType, definition];
    },
  ),
);

const FLEET_SCOPE_BY_MONITOR_TYPE: Map<MonitorType, FleetScopeDefinition> =
  new Map(
    FLEET_SCOPE_DEFINITIONS.filter((definition: FleetScopeDefinition) => {
      return definition.monitorType !== MonitorType.Metrics;
    }).map(
      (
        definition: FleetScopeDefinition,
      ): [MonitorType, FleetScopeDefinition] => {
        return [definition.monitorType, definition];
      },
    ),
  );

/*
 * Curated cloud baseline templates per cloud provider. Each creates ONE
 * fleet-scoped Metrics monitor grouped by the resource's cloud identity
 * attributes (e.g. Dimensions.InstanceId + region + account for EC2), covering
 * every matching resource in the account / project automatically.
 */
export interface CloudFleetBaselineSpec {
  templateId: string;
  provider: CloudProvider;
  resourceGroupLabel: string;
  // Static fleet query filters (e.g. CloudWatch Namespace or GCP resource type).
  fleetFilterAttributes: Dictionary<string>;
  // Per-entity identity attributes to group by.
  fleetGroupByKeys: Array<string>;
}

const CLOUD_FLEET_BASELINE_SPECS: ReadonlyArray<CloudFleetBaselineSpec> = [
  {
    templateId: "cloud-aws-ec2-status-check-failed",
    provider: CloudProvider.AWS,
    resourceGroupLabel: "All AWS EC2 Instances",
    fleetFilterAttributes: {
      [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/EC2",
    },
    fleetGroupByKeys: [
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}InstanceId`,
      CLOUD_ACCOUNT_ID_ATTRIBUTE,
      CLOUD_REGION_ATTRIBUTE,
    ],
  },
  {
    templateId: "cloud-aws-ec2-high-cpu",
    provider: CloudProvider.AWS,
    resourceGroupLabel: "All AWS EC2 Instances",
    fleetFilterAttributes: {
      [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/EC2",
    },
    fleetGroupByKeys: [
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}InstanceId`,
      CLOUD_ACCOUNT_ID_ATTRIBUTE,
      CLOUD_REGION_ATTRIBUTE,
    ],
  },
  {
    templateId: "cloud-aws-rds-high-cpu",
    provider: CloudProvider.AWS,
    resourceGroupLabel: "All AWS RDS Databases",
    fleetFilterAttributes: {
      [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/RDS",
    },
    fleetGroupByKeys: [
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}DBInstanceIdentifier`,
      CLOUD_ACCOUNT_ID_ATTRIBUTE,
      CLOUD_REGION_ATTRIBUTE,
    ],
  },
  {
    templateId: "cloud-aws-lambda-errors",
    provider: CloudProvider.AWS,
    resourceGroupLabel: "All AWS Lambda Functions",
    fleetFilterAttributes: {
      [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/Lambda",
    },
    fleetGroupByKeys: [
      `${AWS_CLOUDWATCH_DIMENSION_PREFIX}FunctionName`,
      CLOUD_ACCOUNT_ID_ATTRIBUTE,
      CLOUD_REGION_ATTRIBUTE,
    ],
  },
  {
    templateId: "cloud-azure-vm-unavailable",
    provider: CloudProvider.Azure,
    resourceGroupLabel: "All Azure VMs",
    fleetFilterAttributes: {},
    fleetGroupByKeys: [AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE],
  },
  {
    templateId: "cloud-azure-vm-high-cpu",
    provider: CloudProvider.Azure,
    resourceGroupLabel: "All Azure VMs",
    fleetFilterAttributes: {},
    fleetGroupByKeys: [AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE],
  },
  {
    templateId: "cloud-azure-sql-high-cpu",
    provider: CloudProvider.Azure,
    resourceGroupLabel: "All Azure SQL Databases",
    fleetFilterAttributes: {},
    fleetGroupByKeys: [AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE],
  },
  {
    templateId: "cloud-gcp-compute-high-cpu",
    provider: CloudProvider.GCP,
    resourceGroupLabel: "All GCP Compute Instances",
    fleetFilterAttributes: {
      [GCP_RESOURCE_TYPE_ATTRIBUTE]: "gce_instance",
    },
    fleetGroupByKeys: [
      "resource.project_id",
      "resource.zone",
      "resource.instance_id",
    ],
  },
  {
    templateId: "cloud-gcp-cloudsql-high-cpu",
    provider: CloudProvider.GCP,
    resourceGroupLabel: "All GCP Cloud SQL Instances",
    fleetFilterAttributes: {
      [GCP_RESOURCE_TYPE_ATTRIBUTE]: "cloudsql_database",
    },
    fleetGroupByKeys: ["resource.project_id", "resource.database_id"],
  },
  {
    templateId: "cloud-gcp-cloudsql-disk-full",
    provider: CloudProvider.GCP,
    resourceGroupLabel: "All GCP Cloud SQL Instances",
    fleetFilterAttributes: {
      [GCP_RESOURCE_TYPE_ATTRIBUTE]: "cloudsql_database",
    },
    fleetGroupByKeys: ["resource.project_id", "resource.database_id"],
  },
];

function isStoppedReportingTemplateId(templateId: string): boolean {
  return (
    templateId.endsWith("-stopped-reporting") ||
    templateId.endsWith("-engine-metrics-stopped") ||
    templateId === "xcp-ng-pool-disconnected"
  );
}

function prependUnique(
  prefix: Array<string>,
  existing: Array<string> | undefined,
): Array<string> {
  const result: Array<string> = [];

  for (const key of [...prefix, ...(existing || [])]) {
    const trimmed: string = key.trim();
    if (trimmed && !result.includes(trimmed)) {
      result.push(trimmed);
    }
  }

  return result;
}

/*
 * Strip a trailing " - All Hosts" or bare " - " from criteria titles on fleet
 * monitors so SeriesContextEnricher can cleanly append the breaching entity's
 * real identity (e.g. "Host: web-01", "Cluster: prod-us-east").
 */
function cleanFleetCriteriaTitles(
  monitorStep: MonitorStep,
  fleetLabel: string,
): void {
  const instances: Array<MonitorCriteriaInstance> =
    monitorStep.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray || [];
  const labelSuffix: string = fleetLabel ? ` - ${fleetLabel}` : "";

  const cleanTitle: (title: string | undefined) => string = (
    title: string | undefined,
  ): string => {
    let text: string = (title || "").trim();

    if (labelSuffix && text.endsWith(labelSuffix)) {
      text = text.slice(0, -labelSuffix.length).trim();
    }

    if (text.endsWith(" -")) {
      text = text.slice(0, -2).trim();
    }

    return text;
  };

  for (const instance of instances) {
    for (const incident of instance.data?.incidents || []) {
      incident.title = cleanTitle(incident.title);
    }
    for (const alert of instance.data?.alerts || []) {
      alert.title = cleanTitle(alert.title);
    }
  }
}

export default class FleetAlertPolicyBuilder {
  public static getFleetScopeDefinition(
    resourceType: MonitorRecommendationResourceType,
  ): FleetScopeDefinition | undefined {
    return FLEET_SCOPE_BY_RESOURCE_TYPE.get(resourceType);
  }

  public static getFleetScopeDefinitionForMonitorType(
    monitorType: MonitorType,
  ): FleetScopeDefinition | undefined {
    return FLEET_SCOPE_BY_MONITOR_TYPE.get(monitorType);
  }

  public static supportsFleetScope(
    resourceType: MonitorRecommendationResourceType,
  ): boolean {
    return FLEET_SCOPE_BY_RESOURCE_TYPE.has(resourceType);
  }

  /*
   * Whether an infrastructure monitor step is fleet-scoped: its single-resource
   * identifier is empty AND every metric query groups by the resource type's
   * fleet identity attribute so each entity is evaluated and alerted on its own.
   *
   * Used by MonitorStep.getValidationError to permit fleet-wide infrastructure
   * monitors while still rejecting accidentally unconfigured single-resource
   * monitors that have neither an identifier nor a fleet group-by.
   */
  public static isFleetScopedStep(
    step: MonitorStep,
    monitorType: MonitorType,
  ): boolean {
    return isFleetScopedInfrastructureStepData(
      step.data as unknown as Record<string, unknown> | undefined,
      monitorType,
    );
  }

  /*
   * Deterministic fleet monitor name, e.g. "All Hosts - High CPU Utilization"
   * or, when narrowed by a scope filter, "All Hosts (env=prod) - High CPU Utilization".
   */
  public static getFleetMonitorName(data: {
    recommendation: MonitorRecommendation;
    fleetLabel?: string | undefined;
    scopeAttributes?: Dictionary<string> | undefined;
  }): string {
    const scope: FleetScopeDefinition | undefined =
      this.getFleetScopeDefinition(data.recommendation.resourceType);
    const baseLabel: string = (
      data.fleetLabel ||
      scope?.fleetLabel ||
      "All Resources"
    ).trim();
    const filterEntries: Array<string> = Object.entries(
      data.scopeAttributes || {},
    )
      .filter(([key, value]: [string, string]): boolean => {
        return Boolean(key.trim() && value.trim());
      })
      .sort(([a]: [string, string], [b]: [string, string]): number => {
        return a.localeCompare(b);
      })
      .map(([key, value]: [string, string]): string => {
        return `${key.trim()}=${value.trim()}`;
      });

    const prefix: string =
      filterEntries.length > 0
        ? `${baseLabel} (${filterEntries.join(", ")})`
        : baseLabel;

    return `${prefix} - ${data.recommendation.name}`;
  }

  /*
   * The cloud provider a CloudResource context names, as the cloud baselines
   * are keyed (getCloudFleetBaselineRecommendations), or undefined for none.
   */
  public static getBaselineCloudProvider(
    context?: MonitorRecommendationContext | undefined,
  ): CloudProvider | undefined {
    const provider: CloudProvider | undefined = (context?.cloudProvider || "")
      .trim()
      .toLowerCase() as CloudProvider | undefined;

    return provider || undefined;
  }

  /*
   * Curated baseline recommendations for 1-click enablement during connect
   * flows and on product list pages, chosen from what the catalog offers a
   * resource of the type in this context (`catalogRecommendations`): what
   * MonitorRecommendationCatalog.getRecommendations(resourceType, context)
   * answers.
   *
   * For StorageArray (whose templates depend on vendor platform) or
   * DatabaseServer (whose templates depend on engine), the context gives
   * that platform/engine's baseline rules. CloudResource's are
   * getCloudFleetBaselineRecommendations'.
   *
   * The builder takes the catalog's answer rather than asking the catalog,
   * which imports every type's alert templates (#12734):
   * FleetBaselineRecommendations asks the whole catalog, and
   * FleetBaselineRecommendationsLoader loads one type's module.
   */
  public static selectBaselineRecommendations(data: {
    resourceType: MonitorRecommendationResourceType;
    catalogRecommendations: Array<MonitorRecommendation>;
  }): Array<MonitorRecommendation> {
    const scope: FleetScopeDefinition | undefined =
      this.getFleetScopeDefinition(data.resourceType);
    if (!scope) {
      return [];
    }

    const catalogRecommendations: Array<MonitorRecommendation> =
      data.catalogRecommendations;

    if (scope.baselineTemplateIds.length === 0) {
      /*
       * Fall back to up to 4 Critical / Warning recommendations when a platform
       * catalog varies dynamically (e.g. StorageArray).
       */
      return catalogRecommendations.slice(0, 4);
    }

    const byTemplateId: Map<string, MonitorRecommendation> = new Map(
      catalogRecommendations.map(
        (rec: MonitorRecommendation): [string, MonitorRecommendation] => {
          return [rec.templateId, rec];
        },
      ),
    );

    const baseline: Array<MonitorRecommendation> = [];
    for (const templateId of scope.baselineTemplateIds) {
      const rec: MonitorRecommendation | undefined =
        byTemplateId.get(templateId);
      if (rec) {
        baseline.push(rec);
      }
    }

    return baseline;
  }

  /*
   * Build fleet-scoped Cloud baseline recommendations for a specific provider
   * (AWS, Azure, GCP) or across all providers when `provider` is omitted,
   * from the cloud templates (`cloudTemplates`: CloudAlertTemplates'
   * getAllCloudAlertTemplates(), handed in so the builder imports no
   * templates, #12734).
   */
  public static getCloudFleetBaselineRecommendations(data: {
    cloudTemplates: Array<CloudAlertTemplate>;
    provider?: CloudProvider | undefined;
    cloudAccountId?: string | undefined;
  }): Array<MonitorRecommendation> {
    const allTemplates: Map<string, CloudAlertTemplate> = new Map(
      data.cloudTemplates.map(
        (template: CloudAlertTemplate): [string, CloudAlertTemplate] => {
          return [template.id, template];
        },
      ),
    );

    const specs: Array<CloudFleetBaselineSpec> =
      CLOUD_FLEET_BASELINE_SPECS.filter(
        (spec: CloudFleetBaselineSpec): boolean => {
          return !data.provider || spec.provider === data.provider;
        },
      );

    const recommendations: Array<MonitorRecommendation> = [];

    for (const spec of specs) {
      const template: CloudAlertTemplate | undefined = allTemplates.get(
        spec.templateId,
      );
      if (!template) {
        continue;
      }

      recommendations.push(
        this.wrapCloudTemplateAsFleetRecommendation({
          template,
          fleetLabel: spec.resourceGroupLabel,
          fleetFilterAttributes: {
            ...spec.fleetFilterAttributes,
            ...(data.cloudAccountId
              ? { [CLOUD_ACCOUNT_ID_ATTRIBUTE]: data.cloudAccountId }
              : {}),
          },
          fleetGroupByKeys: spec.fleetGroupByKeys,
        }),
      );
    }

    return recommendations;
  }

  /*
   * Derive fleet filter attributes and entity identity group-by keys from a
   * cloud resource's `telemetryAttributes` so ANY cloud template (all 100 of
   * them) can be created as 1 fleet-scoped monitor covering every resource of
   * that type in an account.
   */
  public static deriveCloudFleetGrouping(data: {
    provider: string;
    cloudAccountId?: string | undefined;
    sampleTelemetryAttributes: Dictionary<string>;
  }): {
    fleetFilterAttributes: Dictionary<string>;
    fleetGroupByKeys: Array<string>;
  } {
    const provider: string = data.provider.trim().toLowerCase();
    const attrs: Dictionary<string> = data.sampleTelemetryAttributes || {};
    const fleetFilterAttributes: Dictionary<string> = {};
    const fleetGroupByKeys: Array<string> = [];

    if (data.cloudAccountId) {
      fleetFilterAttributes[CLOUD_ACCOUNT_ID_ATTRIBUTE] = data.cloudAccountId;
    }

    if (provider === CloudProvider.AWS) {
      if (attrs[AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]) {
        fleetFilterAttributes[AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE] =
          attrs[AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]!;
      }

      for (const key of Object.keys(attrs).sort()) {
        if (key.startsWith(AWS_CLOUDWATCH_DIMENSION_PREFIX)) {
          fleetGroupByKeys.push(key);
        }
      }

      if (!data.cloudAccountId) {
        fleetGroupByKeys.push(CLOUD_ACCOUNT_ID_ATTRIBUTE);
      }
      fleetGroupByKeys.push(CLOUD_REGION_ATTRIBUTE);
    } else if (provider === CloudProvider.Azure) {
      fleetGroupByKeys.push(AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE);
    } else if (provider === CloudProvider.GCP) {
      if (attrs[GCP_RESOURCE_TYPE_ATTRIBUTE]) {
        fleetFilterAttributes[GCP_RESOURCE_TYPE_ATTRIBUTE] =
          attrs[GCP_RESOURCE_TYPE_ATTRIBUTE]!;
      }

      for (const key of Object.keys(attrs).sort()) {
        if (
          key !== GCP_RESOURCE_TYPE_ATTRIBUTE &&
          key !== CLOUD_ACCOUNT_ID_ATTRIBUTE
        ) {
          fleetGroupByKeys.push(key);
        }
      }

      if (fleetGroupByKeys.length === 0) {
        fleetGroupByKeys.push(
          CLOUD_ACCOUNT_ID_ATTRIBUTE,
          CLOUD_REGION_ATTRIBUTE,
        );
      }
    } else {
      fleetGroupByKeys.push(CLOUD_ACCOUNT_ID_ATTRIBUTE, CLOUD_REGION_ATTRIBUTE);
    }

    return {
      fleetFilterAttributes,
      fleetGroupByKeys: prependUnique(fleetGroupByKeys, []),
    };
  }

  /*
   * Turn any CloudAlertTemplate into a fleet-scoped MonitorRecommendation that
   * builds ONE monitor grouped by cloud resource identity.
   */
  public static wrapCloudTemplateAsFleetRecommendation(data: {
    template: CloudAlertTemplate;
    fleetLabel: string;
    fleetFilterAttributes: Dictionary<string>;
    fleetGroupByKeys: Array<string>;
    readIntervalInMinutes?: number | null | undefined;
    streamedMetrics?: Array<string> | null | undefined;
  }): MonitorRecommendation {
    return {
      recommendationId: buildRecommendationId(
        MonitorRecommendationResourceType.CloudResource,
        data.template.id,
      ),
      recommendationType: RecommendationType.Monitor,
      resourceType: MonitorRecommendationResourceType.CloudResource,
      monitorType: data.template.monitorType,
      templateId: data.template.id,
      name: `${data.fleetLabel} - ${data.template.name}`,
      summary: data.template.summary,
      description: data.template.description,
      category: data.template.category,
      severity: data.template.severity,
      monitoringInterval: data.template.monitoringInterval,
      getMonitorStep: (args: MonitorRecommendationArgs): MonitorStep => {
        const step: MonitorStep = data.template.getMonitorStep({
          cloudResourceId: "",
          telemetryAttributes: { ...data.fleetFilterAttributes },
          readIntervalInMinutes: data.readIntervalInMinutes,
          streamedMetrics: data.streamedMetrics,
          onlineMonitorStatusId: args.onlineMonitorStatusId,
          offlineMonitorStatusId: args.offlineMonitorStatusId,
          defaultIncidentSeverityId: args.defaultIncidentSeverityId,
          defaultAlertSeverityId: args.defaultAlertSeverityId,
          monitorName: data.fleetLabel,
        });

        const metricViewConfig: MetricsViewConfig | undefined =
          step.data?.metricMonitor?.metricViewConfig;

        for (const queryConfig of metricViewConfig?.queryConfigs || []) {
          delete queryConfig.eventScope;
          queryConfig.metricQueryData.groupByAttributeKeys = prependUnique(
            data.fleetGroupByKeys,
            queryConfig.metricQueryData.groupByAttributeKeys,
          );
        }

        cleanFleetCriteriaTitles(step, data.fleetLabel);
        return step;
      },
    };
  }

  /*
   * Build ONE fleet-scoped MonitorStep from any infrastructure recommendation.
   *
   * Clears single-resource identifiers, prepends the resource's fleet identity
   * attribute to `groupByAttributeKeys` (or `groupByAttributes` for Logs
   * monitors), merges any optional scope attribute filters (e.g. `env: prod`),
   * and normalizes criteria titles so per-series alerts name the breaching
   * resource cleanly.
   */
  public static buildFleetMonitorStep(data: {
    recommendation: MonitorRecommendation;
    args: Omit<
      MonitorRecommendationArgs,
      "resourceIdentifier" | "monitorName"
    > & {
      monitorName?: string | undefined;
    };
    scopeAttributes?: Dictionary<string> | undefined;
  }): MonitorStep {
    const scope: FleetScopeDefinition | undefined =
      this.getFleetScopeDefinition(data.recommendation.resourceType);
    const fleetLabel: string =
      data.args.monitorName || scope?.fleetLabel || "All Resources";

    /*
     * Cloud fleet recommendations created via wrapCloudTemplateAsFleetRecommendation
     * already build their fleet-scoped metric step directly (without eventScope).
     * When called with a single-resource CloudResource catalog recommendation
     * (which carries eventScope + per-resource telemetry attributes), strip the
     * per-resource filter and eventScope and group by cloud resource identity.
     */
    if (
      data.recommendation.resourceType ===
      MonitorRecommendationResourceType.CloudResource
    ) {
      const step: MonitorStep = data.recommendation.getMonitorStep({
        ...data.args,
        resourceIdentifier: "",
        monitorName: fleetLabel,
      });

      const queries: Array<MetricQueryConfigData> =
        step.data?.metricMonitor?.metricViewConfig?.queryConfigs || [];
      let convertedFromSingleResource: boolean = false;

      for (const queryConfig of queries) {
        if (queryConfig.eventScope) {
          convertedFromSingleResource = true;
          const rawAttrs: Dictionary<string> = {};
          const existingAttrs: Record<string, unknown> = (queryConfig
            .metricQueryData.filterData.attributes || {}) as Record<
            string,
            unknown
          >;

          for (const [key, value] of Object.entries(existingAttrs)) {
            if (typeof value === "string" && value.trim()) {
              rawAttrs[key] = value;
            }
          }

          const inferredProvider: string = rawAttrs[
            AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE
          ]
            ? CloudProvider.AWS
            : rawAttrs[AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE]
              ? CloudProvider.Azure
              : rawAttrs[GCP_RESOURCE_TYPE_ATTRIBUTE]
                ? CloudProvider.GCP
                : "";

          const grouping: {
            fleetFilterAttributes: Dictionary<string>;
            fleetGroupByKeys: Array<string>;
          } = this.deriveCloudFleetGrouping({
            provider: inferredProvider,
            cloudAccountId: rawAttrs[CLOUD_ACCOUNT_ID_ATTRIBUTE],
            sampleTelemetryAttributes: rawAttrs,
          });

          delete queryConfig.eventScope;
          queryConfig.metricQueryData.filterData.attributes = {
            ...grouping.fleetFilterAttributes,
          };
          queryConfig.metricQueryData.groupByAttributeKeys = prependUnique(
            grouping.fleetGroupByKeys,
            queryConfig.metricQueryData.groupByAttributeKeys,
          );
        }

        if (
          data.scopeAttributes &&
          Object.keys(data.scopeAttributes).length > 0
        ) {
          queryConfig.metricQueryData.filterData.attributes = {
            ...(queryConfig.metricQueryData.filterData.attributes || {}),
            ...data.scopeAttributes,
          };
        }
      }

      if (convertedFromSingleResource) {
        cleanFleetCriteriaTitles(step, fleetLabel);
      }

      return step;
    }

    const step: MonitorStep = data.recommendation.getMonitorStep({
      ...data.args,
      resourceIdentifier: "",
      monitorName: fleetLabel,
    });

    if (!scope || !step.data) {
      return step;
    }

    // 1. Logs-based infrastructure recommendations (e.g. Kubernetes warning events).
    if (
      data.recommendation.monitorType === MonitorType.Logs &&
      step.data.logMonitor
    ) {
      if (scope.logFleetAttributeKey) {
        if (step.data.logMonitor.attributes) {
          delete step.data.logMonitor.attributes[scope.logFleetAttributeKey];
        }
        if (data.scopeAttributes) {
          step.data.logMonitor.attributes = {
            ...(step.data.logMonitor.attributes || {}),
            ...data.scopeAttributes,
          };
        }
        step.data.logMonitor.groupByAttributes = prependUnique(
          [scope.logFleetAttributeKey],
          step.data.logMonitor.groupByAttributes,
        );
      }

      cleanFleetCriteriaTitles(step, fleetLabel);
      return step;
    }

    // 2. DatabaseServer recommendations (MonitorType.Metrics scoped via attribute).
    if (
      data.recommendation.resourceType ===
        MonitorRecommendationResourceType.DatabaseServer &&
      step.data.metricMonitor?.metricViewConfig
    ) {
      const groupByPrefix: Array<string> = isStoppedReportingTemplateId(
        data.recommendation.templateId,
      )
        ? [scope.fleetGroupByKey]
        : [scope.fleetGroupByKey, ...(scope.displayGroupByKeys || [])];

      for (const queryConfig of step.data.metricMonitor.metricViewConfig
        .queryConfigs || []) {
        const attrs: Record<string, unknown> = (queryConfig.metricQueryData
          .filterData.attributes || {}) as Record<string, unknown>;
        delete attrs[DATABASE_SERVER_ID_SCOPE_ATTRIBUTE];

        if (data.scopeAttributes) {
          Object.assign(attrs, data.scopeAttributes);
        }

        queryConfig.metricQueryData.filterData.attributes =
          attrs as Dictionary<string>;
        queryConfig.metricQueryData.groupByAttributeKeys = prependUnique(
          groupByPrefix,
          queryConfig.metricQueryData.groupByAttributeKeys,
        );
      }

      cleanFleetCriteriaTitles(step, fleetLabel);
      return step;
    }

    // 3. Dedicated infrastructure MonitorTypes (Host, Kubernetes, Docker, etc.).
    const stepMeta: InfraFleetStepMeta | undefined =
      INFRA_FLEET_STEP_META[scope.monitorType];

    if (stepMeta) {
      const config: Record<string, unknown> | undefined = (
        step.data as unknown as Record<
          string,
          Record<string, unknown> | undefined
        >
      )[stepMeta.stepKey];

      if (config) {
        config[stepMeta.identifierField] = "";
        delete config["resourceId"];

        const metricViewConfig: MetricsViewConfig | undefined = config[
          "metricViewConfig"
        ] as MetricsViewConfig | undefined;

        const groupByPrefix: Array<string> = isStoppedReportingTemplateId(
          data.recommendation.templateId,
        )
          ? [scope.fleetGroupByKey]
          : [scope.fleetGroupByKey, ...(scope.displayGroupByKeys || [])];

        for (const queryConfig of metricViewConfig?.queryConfigs || []) {
          if (data.scopeAttributes) {
            queryConfig.metricQueryData.filterData.attributes = {
              ...(queryConfig.metricQueryData.filterData.attributes || {}),
              ...data.scopeAttributes,
            };
          }

          queryConfig.metricQueryData.groupByAttributeKeys = prependUnique(
            groupByPrefix,
            queryConfig.metricQueryData.groupByAttributeKeys,
          );
        }
      }
    }

    cleanFleetCriteriaTitles(step, fleetLabel);
    return step;
  }

  /*
   * Build the complete MonitorSteps for a fleet-scoped recommendation,
   * applying the user's notification settings (Alert/Incident mode, on-call
   * policies, severity mapping, owners, labels).
   */
  public static buildFleetMonitorSteps(data: {
    recommendation: MonitorRecommendation;
    args: Omit<MonitorRecommendationArgs, "resourceIdentifier" | "monitorName">;
    defaultMonitorStatusId: ObjectID;
    notificationSettings?:
      | MonitorRecommendationNotificationSettings
      | undefined;
    scopeAttributes?: Dictionary<string> | undefined;
  }): MonitorSteps {
    const monitorStep: MonitorStep = this.buildFleetMonitorStep({
      recommendation: data.recommendation,
      args: data.args,
      scopeAttributes: data.scopeAttributes,
    });

    if (data.notificationSettings) {
      MonitorRecommendationUtil.applyNotificationSettingsToMonitorStep({
        monitorStep,
        notificationSettings: data.notificationSettings,
        severity: data.recommendation.severity,
      });
    }

    const monitorSteps: MonitorSteps = new MonitorSteps();
    monitorSteps.data = {
      monitorStepsInstanceArray: [monitorStep],
      defaultMonitorStatusId: data.defaultMonitorStatusId,
    };

    return monitorSteps;
  }

  /*
   * Build ONE fleet-scoped Monitor ready to POST via ModelAPI / MonitorService.
   */
  public static buildFleetMonitor(data: {
    recommendation: MonitorRecommendation;
    args: Omit<MonitorRecommendationArgs, "resourceIdentifier" | "monitorName">;
    defaultMonitorStatusId: ObjectID;
    notificationSettings: MonitorRecommendationNotificationSettings;
    fleetLabel?: string | undefined;
    scopeAttributes?: Dictionary<string> | undefined;
  }): Monitor {
    const isCloudBaselineWithPrefix: boolean =
      data.recommendation.resourceType ===
        MonitorRecommendationResourceType.CloudResource &&
      data.recommendation.name.startsWith("All ");

    const monitorName: string = isCloudBaselineWithPrefix
      ? data.recommendation.name
      : this.getFleetMonitorName({
          recommendation: data.recommendation,
          fleetLabel: data.fleetLabel,
          scopeAttributes: data.scopeAttributes,
        });

    const monitor: Monitor = new Monitor();
    monitor.name = monitorName;
    monitor.description = data.recommendation.description;
    monitor.monitorType = data.recommendation.monitorType;

    if (data.recommendation.monitoringInterval) {
      monitor.monitoringInterval = data.recommendation.monitoringInterval;
    }

    monitor.monitorSteps = this.buildFleetMonitorSteps({
      recommendation: data.recommendation,
      args: data.args,
      defaultMonitorStatusId: data.defaultMonitorStatusId,
      notificationSettings: data.notificationSettings,
      scopeAttributes: data.scopeAttributes,
    });

    if (
      data.notificationSettings.labelIds &&
      data.notificationSettings.labelIds.length > 0
    ) {
      monitor.labels = data.notificationSettings.labelIds.map(
        (labelId: ObjectID): Label => {
          const label: Label = new Label();
          label.id = labelId;
          return label;
        },
      );
    }

    return monitor;
  }

  /*
   * Turn selected recommendations into ONE fleet-scoped Monitor per template
   * (skipping any already covered by an existing fleet monitor).
   */
  public static buildFleetCreatePlan(data: {
    recommendations: Array<MonitorRecommendation>;
    selectedRecommendationIds: Array<string>;
    args: Omit<MonitorRecommendationArgs, "resourceIdentifier" | "monitorName">;
    defaultMonitorStatusId: ObjectID;
    notificationSettings: MonitorRecommendationNotificationSettings;
    coveredRecommendationIds?: Set<string> | undefined;
    fleetLabel?: string | undefined;
    scopeAttributes?: Dictionary<string> | undefined;
  }): Array<MonitorRecommendationCreatePlanItem> {
    const miscDataProps: JSONObject = {
      ...MonitorRecommendationCreateUtil.buildMiscDataProps(
        data.notificationSettings,
      ),
      ...getNumbersTakenNameData(),
    };

    const creatableIds: Array<string> = data.coveredRecommendationIds
      ? MonitorRecommendationCreateUtil.getCreatableSelection({
          selectedRecommendationIds: data.selectedRecommendationIds,
          coveredRecommendationIds: data.coveredRecommendationIds,
        })
      : data.selectedRecommendationIds;

    const plan: Array<MonitorRecommendationCreatePlanItem> = [];
    const seenIds: Set<string> = new Set<string>();

    for (const recommendationId of creatableIds) {
      if (seenIds.has(recommendationId)) {
        continue;
      }
      seenIds.add(recommendationId);

      const recommendation: MonitorRecommendation | undefined =
        data.recommendations.find((item: MonitorRecommendation): boolean => {
          return item.recommendationId === recommendationId;
        });

      if (!recommendation) {
        continue;
      }

      const monitor: Monitor = this.buildFleetMonitor({
        recommendation,
        args: data.args,
        defaultMonitorStatusId: data.defaultMonitorStatusId,
        notificationSettings: data.notificationSettings,
        fleetLabel: data.fleetLabel,
        scopeAttributes: data.scopeAttributes,
      });

      plan.push({
        recommendation,
        monitor,
        miscDataProps,
      });
    }

    return plan;
  }

  /*
   * Build the serialized coverage fingerprint for a fleet-scoped recommendation
   * so MonitorRecommendationCoverageApi / MonitorRecommendationCoverageQuery
   * can detect existing fleet monitors and avoid creating duplicates.
   */
  public static getFleetSerializedFingerprint(data: {
    recommendation: MonitorRecommendation;
    args: Omit<MonitorRecommendationArgs, "resourceIdentifier" | "monitorName">;
    scopeAttributes?: Dictionary<string> | undefined;
  }): string | undefined {
    const step: MonitorStep = this.buildFleetMonitorStep({
      recommendation: data.recommendation,
      args: data.args,
      scopeAttributes: data.scopeAttributes,
    });

    const fingerprint: MonitorRecommendationFingerprint | undefined =
      MonitorRecommendationUtil.getFingerprintFromMonitorStep(step);

    if (!fingerprint) {
      return undefined;
    }

    return MonitorRecommendationUtil.serializeFingerprint(fingerprint);
  }
}
