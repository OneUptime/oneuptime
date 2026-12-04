/*
 * THE ATTRIBUTES A RESOURCE'S ALERTS ARE SCOPED BY (#12734).
 *
 * Each of these names the resource that one row of telemetry belongs to,
 * as its template module's queries filter on it. They were declared in
 * those modules, so code that only needed the name loaded the module's
 * templates with it. The recommendations' fingerprints
 * (MonitorRecommendationUtil) and the fleet-wide alerts
 * (FleetAlertPolicyBuilder) read every resource type's attribute, so every
 * page that counted or offered one type's alerts brought every type's
 * templates. The template modules export them as before.
 *
 * Each is stored in customers' telemetry, monitors and dashboards: never
 * rename one. Each is written out, rather than read from the module that
 * names the attribute, so reading one loads nothing else
 * (AlertScopeAttributes.test holds each to its source).
 */

/*
 * The attribute ingest stamps on every row of a database's own telemetry, and
 * the one every template query filters on. Kept as a literal here rather than
 * imported from the server-side ingest code: Types must stay isomorphic.
 * (DatabaseAlertTemplates)
 */
export const DATABASE_SERVER_ID_SCOPE_ATTRIBUTE: string =
  "oneuptime.database.server.id";

// The attribute every query is scoped by: the store's tables and nothing else (DataObservabilityAlertTemplates). DataObservabilityAttribute.DataStoreId.
export const DATA_STORE_ID_SCOPE_ATTRIBUTE: string = "oneuptime.data.store.id";

// The attribute every query is scoped by: this pipeline's runs and nothing else (DataPipelineAlertTemplates). DataPipelineAttribute.PipelineId.
export const DATA_PIPELINE_ID_SCOPE_ATTRIBUTE: string =
  "oneuptime.data.pipeline.id";

// The resource attribute every record of a cluster's agent carries (KubernetesEventAlertTemplates).
export const KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE: string =
  "resource.k8s.cluster.name";

// The resource attribute every record of a cluster carries, as logs store it (ProxmoxNotificationAlertTemplates).
export const PROXMOX_CLUSTER_NAME_LOG_ATTRIBUTE: string =
  "resource.proxmox.cluster.name";

// The resource attribute every record of a pool carries, as logs store it (XcpNgEventAlertTemplates): XCP_NG_POOL_ID_ATTRIBUTE as a resource's.
export const XCP_NG_POOL_ID_LOG_ATTRIBUTE: string = "resource.xcp_ng.pool.id";

// The resource attribute every line of an array's agent carries, as logs store it (StorageArrayLogAlertTemplates).
export const STORAGE_ARRAY_NAME_LOG_ATTRIBUTE: string =
  "resource.storage.array.name";

// The resource attribute the agent stamps on every record of a cloud, as logs store it (Utils/OpenStack/OpenStackLogs).
export const OPENSTACK_CLOUD_LOG_ATTRIBUTE: string =
  "resource.openstack.cloud.name";
