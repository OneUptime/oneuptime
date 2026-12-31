import PageMap from "./PageMap";
import RouteParams from "./RouteParams";
import Route from "Common/Types/API/Route";
import Dictionary from "Common/Types/Dictionary";
import ObjectID from "Common/Types/ObjectID";
import ProjectUtil from "Common/UI/Utils/Project";
import { ON_CALL_RULES_PAGE_PATH } from "Common/Types/NotificationRule/OnCallRuleKind";
import { getDeveloperDocsRouteMapEntries } from "../Components/DeveloperDocs/DeveloperDocsPages";
import { MOVED_CODE_ROOT_PATHS } from "../Routes/MovedPagePaths";

export const MonitorsRoutePath: Dictionary<string> = {
  [PageMap.MONITORS_INOPERATIONAL]: "inoperational",
  [PageMap.MONITOR_CREATE]: "create",
  [PageMap.MONITOR_GUIDED_SETUP]: "setup",
  [PageMap.MONITORS_DISABLED]: "disabled",
  [PageMap.MONITORS_ARCHIVED]: "archived",
  [PageMap.MONITORS_PROBE_DISCONNECTED]: "probe-disconnected",
  [PageMap.MONITORS_PROBE_DISABLED]: "probe-disabled",
  [PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK]: "workspace-connection-slack",
  [PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX]: "workspace-connection-matrix",
  [PageMap.MONITORS_WORKSPACE_CONNECTIONS]: "workspace-connections",

  // Monitor Settings
  [PageMap.MONITORS_SETTINGS]: "settings/status",
  [PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
  [PageMap.MONITORS_SETTINGS_SECRETS]: "settings/secrets",
  [PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS]:
    "settings/incoming-request-secrets",
  [PageMap.MONITORS_SETTINGS_TEMPLATES]: "settings/templates",
  [PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW]: `settings/templates/${RouteParams.ModelID}`,
  [PageMap.MONITORS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.MONITORS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.MONITORS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.MONITORS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.MONITORS_SETTINGS_PROBES]: "settings/probes",
  [PageMap.MONITORS_SETTINGS_PROBE_VIEW]: `settings/probes/${RouteParams.ModelID}`,

  [PageMap.MONITOR_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.MONITOR_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.MONITOR_VIEW_STATUS_TIMELINE]: `${RouteParams.ModelID}/status-timeline`,
  [PageMap.MONITOR_VIEW_SLOS]: `${RouteParams.ModelID}/slos`,
  [PageMap.MONITOR_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.MONITOR_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.MONITOR_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.MONITOR_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.MONITOR_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.MONITOR_VIEW_CRITERIA]: `${RouteParams.ModelID}/criteria`,
  [PageMap.MONITOR_VIEW_DEPENDENCIES]: `${RouteParams.ModelID}/dependencies`,
  [PageMap.MONITOR_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.MONITOR_VIEW_PROBES]: `${RouteParams.ModelID}/probes`,
  [PageMap.MONITOR_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.MONITOR_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.MONITOR_VIEW_NOTIFICATION_LOGS]: `${RouteParams.ModelID}/notification-logs`,
  [PageMap.MONITOR_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
};

export const ServiceRoutePath: Dictionary<string> = {
  [PageMap.SERVICE_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.SERVICE_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.SERVICE_VIEW_MONITORS]: `${RouteParams.ModelID}/monitors`,
  [PageMap.SERVICE_VIEW_DEPENDENCIES]: `${RouteParams.ModelID}/dependencies`,
  [PageMap.SERVICE_VIEW_SLOS]: `${RouteParams.ModelID}/slos`,
  [PageMap.SERVICE_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.SERVICE_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.SERVICE_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.SERVICE_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.SERVICE_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.SERVICE_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.SERVICE_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.SERVICE_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.SERVICE_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.SERVICE_VIEW_PROFILES]: `${RouteParams.ModelID}/profiles`,
  [PageMap.SERVICE_VIEW_EXCEPTIONS]: `${RouteParams.ModelID}/exceptions`,
  [PageMap.SERVICE_VIEW_SOURCE_MAPS]: `${RouteParams.ModelID}/source-maps`,
  [PageMap.SERVICE_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.SERVICE_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.SERVICE_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.SERVICE_VIEW_DATA_SECURITY]: `${RouteParams.ModelID}/data-security`,
  [PageMap.SERVICE_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.SERVICE_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.SERVICE_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.SERVICE_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.SERVICE_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.SERVICE_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS]: `settings/custom-fields`,
  [PageMap.SERVICE_ARCHIVED]: `archived`,
  [PageMap.SERVICES_GUIDED_SETUP]: `setup`,
};

/*
 * Code, under /code: the request box and every task are the mount itself,
 * the connected repositories are repositories, a repository's pages hang
 * off repositories/:id, and a task's off tasks/:id - tasks are addressed on
 * their own, so a task with no repository still has a page.
 */
export const CodeRoutePath: Dictionary<string> = {
  [PageMap.CODE_REPOSITORIES]: `repositories`,
  [PageMap.CODE_REPOSITORY_VIEW]: `repositories/${RouteParams.ModelID}`,
  [PageMap.CODE_REPOSITORY_VIEW_AUDIT_LOGS]: `repositories/${RouteParams.ModelID}/audit-logs`,
  [PageMap.CODE_REPOSITORY_VIEW_DELETE]: `repositories/${RouteParams.ModelID}/delete`,
  [PageMap.CODE_REPOSITORY_VIEW_SETTINGS]: `repositories/${RouteParams.ModelID}/settings`,
  [PageMap.CODE_REPOSITORY_VIEW_PRODUCTION_REVIEWS]: `repositories/${RouteParams.ModelID}/production-reviews`,
  [PageMap.CODE_TASK_VIEW]: `tasks/${RouteParams.ModelID}`,
  [PageMap.CODE_TASK_VIEW_LOG]: `tasks/${RouteParams.ModelID}/log`,
};

export const KubernetesRoutePath: Dictionary<string> = {
  [PageMap.KUBERNETES_CLUSTER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACES]: `${RouteParams.ModelID}/namespaces`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACE_DETAIL]: `${RouteParams.ModelID}/namespaces/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_PODS]: `${RouteParams.ModelID}/pods`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL]: `${RouteParams.ModelID}/pods/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTS]: `${RouteParams.ModelID}/deployments`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENT_DETAIL]: `${RouteParams.ModelID}/deployments/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSETS]: `${RouteParams.ModelID}/statefulsets`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSET_DETAIL]: `${RouteParams.ModelID}/statefulsets/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSETS]: `${RouteParams.ModelID}/daemonsets`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSET_DETAIL]: `${RouteParams.ModelID}/daemonsets/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_JOBS]: `${RouteParams.ModelID}/jobs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_JOB_DETAIL]: `${RouteParams.ModelID}/jobs/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOBS]: `${RouteParams.ModelID}/cronjobs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOB_DETAIL]: `${RouteParams.ModelID}/cronjobs/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_NODES]: `${RouteParams.ModelID}/nodes`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_NODE_DETAIL]: `${RouteParams.ModelID}/nodes/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINERS]: `${RouteParams.ModelID}/containers`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINER_DETAIL]: `${RouteParams.ModelID}/containers/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_PVCS]: `${RouteParams.ModelID}/pvcs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_PVC_DETAIL]: `${RouteParams.ModelID}/pvcs/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_PVS]: `${RouteParams.ModelID}/pvs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_PV_DETAIL]: `${RouteParams.ModelID}/pvs/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_HPAS]: `${RouteParams.ModelID}/hpas`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_HPA_DETAIL]: `${RouteParams.ModelID}/hpas/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_VPAS]: `${RouteParams.ModelID}/vpas`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_VPA_DETAIL]: `${RouteParams.ModelID}/vpas/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIGS]: `${RouteParams.ModelID}/deploymentconfigs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIG_DETAIL]: `${RouteParams.ModelID}/deploymentconfigs/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_ROUTES]: `${RouteParams.ModelID}/routes`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_ROUTE_DETAIL]: `${RouteParams.ModelID}/routes/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_SERVICES]: `${RouteParams.ModelID}/services`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_DETAIL]: `${RouteParams.ModelID}/services/${RouteParams.SubModelID}`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS]: `${RouteParams.ModelID}/events`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DATA_SECURITY]: `${RouteParams.ModelID}/data-security`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_AI]: `${RouteParams.ModelID}/ai`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_COSTS]: `${RouteParams.ModelID}/costs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE]: `${RouteParams.ModelID}/control-plane`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_MESH]: `${RouteParams.ModelID}/service-mesh`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_PROFILES]: `${RouteParams.ModelID}/profiles`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.KUBERNETES_DOCUMENTATION]: `documentation`,
  [PageMap.KUBERNETES_COSTS]: `costs`,
  [PageMap.KUBERNETES_COMPLIANCE]: `compliance`,
  [PageMap.KUBERNETES_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.KUBERNETES_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.KUBERNETES_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.KUBERNETES_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.KUBERNETES_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.KUBERNETES_ARCHIVED]: `archived`,
};

export const NetworkDeviceRoutePath: Dictionary<string> = {
  [PageMap.NETWORK_OVERVIEW]: `overview`,
  [PageMap.NETWORK_TRAFFIC]: `traffic`,
  [PageMap.NETWORK_EVENTS]: `events`,
  [PageMap.NETWORK_DEVICE_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.NETWORK_DEVICE_VIEW_INTERFACES]: `${RouteParams.ModelID}/interfaces`,
  [PageMap.NETWORK_DEVICE_VIEW_TABLES]: `${RouteParams.ModelID}/tables`,
  [PageMap.NETWORK_DEVICE_VIEW_SNMP_WALK]: `${RouteParams.ModelID}/snmp-walk`,
  [PageMap.NETWORK_DEVICE_VIEW_WIFI]: `${RouteParams.ModelID}/wifi`,
  [PageMap.NETWORK_DEVICE_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.NETWORK_DEVICE_VIEW_TRAFFIC]: `${RouteParams.ModelID}/traffic`,
  [PageMap.NETWORK_DEVICE_VIEW_EVENTS]: `${RouteParams.ModelID}/events`,
  [PageMap.NETWORK_DEVICE_VIEW_MONITORS]: `${RouteParams.ModelID}/monitors`,
  [PageMap.NETWORK_DEVICE_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.NETWORK_DEVICE_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.NETWORK_DEVICE_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.NETWORK_DEVICE_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.NETWORK_DEVICE_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.NETWORK_DEVICE_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.NETWORK_DEVICE_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.NETWORK_DEVICE_ARCHIVED]: `archived`,
  [PageMap.NETWORK_DEVICE_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.NETWORK_DEVICE_SETTINGS_LINK_RULES]: `settings/link-rules`,
  [PageMap.NETWORK_DEVICE_SETTINGS_RULES_AUDIT_LOGS]:
    "settings/rules-audit-logs",
  [PageMap.NETWORK_DEVICE_SETTINGS_AUTO_IMPORT_RULES]: `settings/auto-import-rules`,
  [PageMap.NETWORK_DEVICE_SETTINGS_OID_TEMPLATES]: `settings/oid-collection-templates`,
  [PageMap.NETWORK_DEVICE_SETTINGS_DEVICE_ROLES]: `settings/device-roles`,
  [PageMap.NETWORK_DEVICE_SETTINGS_ADDRESS_NAMES]: `settings/address-names`,
  [PageMap.NETWORK_DEVICE_SETTINGS_NAMING_RULES]: `settings/naming-rules`,
  [PageMap.NETWORK_DEVICE_SETTINGS_SNMP_CREDENTIAL_PROFILES]: `settings/snmp-credential-profiles`,
  [PageMap.NETWORK_DEVICE_SETTINGS_ALERT_POLICIES]: `settings/alert-policies`,
  [PageMap.NETWORK_DEVICE_DISCOVERY]: `discovery`,
  [PageMap.NETWORK_DEVICE_TOPOLOGY]: `topology`,
  [PageMap.NETWORK_DEVICE_LATENCY_MATRIX]: `latency-matrix`,
  [PageMap.NETWORK_DEVICE_ENDPOINTS]: `endpoints`,
  [PageMap.NETWORK_DEVICE_LINKS]: `device-links`,
  /*
   * Many devices' SNMP walk (issue #5548). A static segment, which React
   * Router ranks above a device's dynamic id, as `discovery` is.
   */
  [PageMap.NETWORK_SNMP_WALK]: `snmp-walk`,
};

export const SloRoutePath: Dictionary<string> = {
  /*
   * A page of the SLO list layout, not of an SLO: React Router ranks this
   * static segment above the view's dynamic `:id`, so it is never read as an
   * SLO id.
   */
  [PageMap.SLOS_ARCHIVED]: `archived`,
  // Also list-layout pages; the `settings` segment is never an SLO id either.
  [PageMap.SLOS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.SLOS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.SLOS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.SLOS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  /*
   * The Workspace section's pages: list-layout pages too, whose static
   * segments React Router ranks above the view's `:id`.
   */
  [PageMap.SLOS_WORKSPACE_CONNECTION_SLACK]: "workspace-connection-slack",
  [PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX]: "workspace-connection-matrix",
  [PageMap.SLOS_WORKSPACE_CONNECTIONS]: "workspace-connections",
  [PageMap.SLO_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.SLO_VIEW_MONITORS]: `${RouteParams.ModelID}/monitors`,
  [PageMap.SLO_VIEW_MONITOR_RULES]: `${RouteParams.ModelID}/monitor-rules`,
  [PageMap.SLO_VIEW_MONITOR_RULE_VIEW]: `${RouteParams.ModelID}/monitor-rules/${RouteParams.SubModelID}`,
  [PageMap.SLO_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.SLO_VIEW_MONTHLY_REPORT]: `${RouteParams.ModelID}/monthly-report`,
  [PageMap.SLO_VIEW_CHARTS]: `${RouteParams.ModelID}/charts`,
  [PageMap.SLO_VIEW_BURN_RATE_RULES]: `${RouteParams.ModelID}/burn-rate-rules`,
  [PageMap.SLO_VIEW_ERROR_BUDGET_POLICY]: `${RouteParams.ModelID}/error-budget-policy`,
  [PageMap.SLO_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.SLO_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.SLO_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.SLO_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.SLO_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.SLO_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.SLO_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
};

export const NetworkSiteRoutePath: Dictionary<string> = {
  [PageMap.NETWORK_SITE_VIEW]: `view/${RouteParams.ModelID}`,
  [PageMap.NETWORK_SITE_VIEW_DEVICES]: `view/${RouteParams.ModelID}/devices`,
  [PageMap.NETWORK_SITE_VIEW_MONITORS]: `view/${RouteParams.ModelID}/monitors`,
  [PageMap.NETWORK_SITE_VIEW_CHILD_SITES]: `view/${RouteParams.ModelID}/child-sites`,
  [PageMap.NETWORK_SITE_VIEW_ENDPOINTS]: `view/${RouteParams.ModelID}/endpoints`,
  [PageMap.NETWORK_SITE_VIEW_TRAFFIC]: `view/${RouteParams.ModelID}/traffic`,
  [PageMap.NETWORK_SITE_VIEW_STATUS_TIMELINE]: `view/${RouteParams.ModelID}/status-timeline`,
  [PageMap.NETWORK_SITE_VIEW_SCHEDULED_MAINTENANCE]: `view/${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.NETWORK_SITE_VIEW_OWNERS]: `view/${RouteParams.ModelID}/owners`,
  [PageMap.NETWORK_SITE_VIEW_SETTINGS]: `view/${RouteParams.ModelID}/settings`,
  [PageMap.NETWORK_SITE_VIEW_AUDIT_LOGS]: `view/${RouteParams.ModelID}/audit-logs`,
  [PageMap.NETWORK_SITE_VIEW_DELETE]: `view/${RouteParams.ModelID}/delete`,
  [PageMap.NETWORK_SITE_MAP]: `map`,
  [PageMap.NETWORK_SITE_ASSIGNMENT_RULES]: `assignment-rules`,
  [PageMap.NETWORK_SITE_LINKS]: `links`,
  [PageMap.NETWORK_SITE_SETTINGS_SITE_TYPES]: `settings/site-types`,
};

export const DockerRoutePath: Dictionary<string> = {
  [PageMap.DOCKER_HOST_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.DOCKER_HOST_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.DOCKER_HOST_VIEW_CONTAINERS]: `${RouteParams.ModelID}/containers`,
  [PageMap.DOCKER_HOST_VIEW_CONTAINER_DETAIL]: `${RouteParams.ModelID}/containers/${RouteParams.SubModelID}`,
  [PageMap.DOCKER_HOST_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.DOCKER_HOST_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.DOCKER_HOST_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.DOCKER_HOST_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.DOCKER_HOST_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.DOCKER_HOST_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.DOCKER_HOST_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.DOCKER_HOST_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.DOCKER_HOST_VIEW_PROFILES]: `${RouteParams.ModelID}/profiles`,
  [PageMap.DOCKER_HOST_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.DOCKER_HOST_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.DOCKER_HOST_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.DOCKER_HOST_VIEW_DATA_SECURITY]: `${RouteParams.ModelID}/data-security`,
  [PageMap.DOCKER_HOST_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.DOCKER_HOST_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.DOCKER_HOST_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.DOCKER_HOST_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.DOCKER_HOST_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.DOCKER_HOST_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.DOCKER_HOST_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.DOCKER_DOCUMENTATION]: `documentation`,
  [PageMap.DOCKER_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.DOCKER_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.DOCKER_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.DOCKER_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.DOCKER_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.DOCKER_ARCHIVED]: `archived`,
};

export const PodmanRoutePath: Dictionary<string> = {
  [PageMap.PODMAN_HOST_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.PODMAN_HOST_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.PODMAN_HOST_VIEW_CONTAINERS]: `${RouteParams.ModelID}/containers`,
  [PageMap.PODMAN_HOST_VIEW_CONTAINER_DETAIL]: `${RouteParams.ModelID}/containers/${RouteParams.SubModelID}`,
  [PageMap.PODMAN_HOST_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.PODMAN_HOST_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.PODMAN_HOST_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.PODMAN_HOST_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.PODMAN_HOST_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.PODMAN_HOST_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.PODMAN_HOST_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.PODMAN_HOST_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.PODMAN_HOST_VIEW_PROFILES]: `${RouteParams.ModelID}/profiles`,
  [PageMap.PODMAN_HOST_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.PODMAN_HOST_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.PODMAN_HOST_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.PODMAN_HOST_VIEW_DATA_SECURITY]: `${RouteParams.ModelID}/data-security`,
  [PageMap.PODMAN_HOST_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.PODMAN_HOST_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.PODMAN_HOST_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.PODMAN_HOST_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.PODMAN_HOST_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.PODMAN_HOST_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.PODMAN_HOST_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.PODMAN_DOCUMENTATION]: `documentation`,
  [PageMap.PODMAN_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.PODMAN_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.PODMAN_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.PODMAN_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.PODMAN_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.PODMAN_ARCHIVED]: `archived`,
};

export const ProxmoxRoutePath: Dictionary<string> = {
  [PageMap.PROXMOX_CLUSTER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.PROXMOX_CLUSTER_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.PROXMOX_CLUSTER_VIEW_NODES]: `${RouteParams.ModelID}/nodes`,
  [PageMap.PROXMOX_CLUSTER_VIEW_NODE_DETAIL]: `${RouteParams.ModelID}/nodes/${RouteParams.SubModelID}`,
  [PageMap.PROXMOX_CLUSTER_VIEW_GUESTS]: `${RouteParams.ModelID}/guests`,
  [PageMap.PROXMOX_CLUSTER_VIEW_GUEST_DETAIL]: `${RouteParams.ModelID}/guests/${RouteParams.SubModelID}`,
  [PageMap.PROXMOX_CLUSTER_VIEW_STORAGE]: `${RouteParams.ModelID}/storage`,
  [PageMap.PROXMOX_CLUSTER_VIEW_STORAGE_DETAIL]: `${RouteParams.ModelID}/storage/${RouteParams.SubModelID}`,
  [PageMap.PROXMOX_CLUSTER_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.PROXMOX_CLUSTER_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.PROXMOX_CLUSTER_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.PROXMOX_CLUSTER_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.PROXMOX_CLUSTER_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.PROXMOX_CLUSTER_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.PROXMOX_CLUSTER_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.PROXMOX_CLUSTER_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.PROXMOX_CLUSTER_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.PROXMOX_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.PROXMOX_CLUSTER_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.PROXMOX_CLUSTER_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.PROXMOX_CLUSTER_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.PROXMOX_CLUSTER_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.PROXMOX_CLUSTER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.PROXMOX_CLUSTER_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.PROXMOX_DOCUMENTATION]: `documentation`,
  [PageMap.PROXMOX_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.PROXMOX_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.PROXMOX_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.PROXMOX_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.PROXMOX_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.PROXMOX_ARCHIVED]: `archived`,
};

export const OpenStackRoutePath: Dictionary<string> = {
  [PageMap.OPENSTACK_CLOUD_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SERVICES]: `${RouteParams.ModelID}/services`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SERVICE_DETAIL]: `${RouteParams.ModelID}/services/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISORS]: `${RouteParams.ModelID}/hypervisors`,
  [PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISOR_DETAIL]: `${RouteParams.ModelID}/hypervisors/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_INSTANCES]: `${RouteParams.ModelID}/instances`,
  [PageMap.OPENSTACK_CLOUD_VIEW_INSTANCE_DETAIL]: `${RouteParams.ModelID}/instances/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORKS]: `${RouteParams.ModelID}/networks`,
  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_DETAIL]: `${RouteParams.ModelID}/networks/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_ROUTERS]: `${RouteParams.ModelID}/routers`,
  [PageMap.OPENSTACK_CLOUD_VIEW_ROUTER_DETAIL]: `${RouteParams.ModelID}/routers/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IPS]: `${RouteParams.ModelID}/floating-ips`,
  [PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODES]: `${RouteParams.ModelID}/bare-metal`,
  [PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODE_DETAIL]: `${RouteParams.ModelID}/bare-metal/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_VOLUMES]: `${RouteParams.ModelID}/volumes`,
  [PageMap.OPENSTACK_CLOUD_VIEW_VOLUME_DETAIL]: `${RouteParams.ModelID}/volumes/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOLS]: `${RouteParams.ModelID}/storage-pools`,
  [PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOL_DETAIL]: `${RouteParams.ModelID}/storage-pools/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_IMAGES]: `${RouteParams.ModelID}/images`,
  [PageMap.OPENSTACK_CLOUD_VIEW_FLAVORS]: `${RouteParams.ModelID}/flavors`,
  [PageMap.OPENSTACK_CLOUD_VIEW_FLAVOR_DETAIL]: `${RouteParams.ModelID}/flavors/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONES]: `${RouteParams.ModelID}/availability-zones`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONE_DETAIL]: `${RouteParams.ModelID}/availability-zones/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATES]: `${RouteParams.ModelID}/aggregates`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATE_DETAIL]: `${RouteParams.ModelID}/aggregates/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SUBNETS]: `${RouteParams.ModelID}/subnets`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SUBNET_DETAIL]: `${RouteParams.ModelID}/subnets/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IP_DETAIL]: `${RouteParams.ModelID}/floating-ips/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENTS]: `${RouteParams.ModelID}/network-agents`,
  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENT_DETAIL]: `${RouteParams.ModelID}/network-agents/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SNAPSHOTS]: `${RouteParams.ModelID}/snapshots`,
  [PageMap.OPENSTACK_CLOUD_VIEW_IMAGE_DETAIL]: `${RouteParams.ModelID}/images/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_STACKS]: `${RouteParams.ModelID}/stacks`,
  [PageMap.OPENSTACK_CLOUD_VIEW_STACK_DETAIL]: `${RouteParams.ModelID}/stacks/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTERS]: `${RouteParams.ModelID}/kubernetes-clusters`,
  [PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTER_DETAIL]: `${RouteParams.ModelID}/kubernetes-clusters/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SHARES]: `${RouteParams.ModelID}/shares`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SHARE_DETAIL]: `${RouteParams.ModelID}/shares/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCERS]: `${RouteParams.ModelID}/load-balancers`,
  [PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCER_DETAIL]: `${RouteParams.ModelID}/load-balancers/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCER_POOL_DETAIL]: `${RouteParams.ModelID}/load-balancer-pools/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AMPHORA_DETAIL]: `${RouteParams.ModelID}/amphorae/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONES]: `${RouteParams.ModelID}/dns-zones`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONE_DETAIL]: `${RouteParams.ModelID}/dns-zones/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINERS]: `${RouteParams.ModelID}/object-containers`,
  [PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINER_DETAIL]: `${RouteParams.ModelID}/object-containers/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCES]: `${RouteParams.ModelID}/databases`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCE_DETAIL]: `${RouteParams.ModelID}/databases/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_PROJECTS]: `${RouteParams.ModelID}/projects`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DOMAINS]: `${RouteParams.ModelID}/domains`,
  [PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE]: `${RouteParams.ModelID}/control-plane`,
  [PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE_DEPENDENCY]: `${RouteParams.ModelID}/control-plane/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_PROJECT_DETAIL]: `${RouteParams.ModelID}/projects/${RouteParams.SubModelID}`,
  [PageMap.OPENSTACK_CLOUD_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.OPENSTACK_CLOUD_VIEW_CAPACITY]: `${RouteParams.ModelID}/capacity`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SPEND]: `${RouteParams.ModelID}/spend`,
  [PageMap.OPENSTACK_CLOUD_VIEW_STATUS_PAGES]: `${RouteParams.ModelID}/status-pages`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.OPENSTACK_CLOUD_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.OPENSTACK_CLOUD_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.OPENSTACK_CLOUD_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.OPENSTACK_CLOUD_VIEW_CHECKS]: `${RouteParams.ModelID}/checks`,
  [PageMap.OPENSTACK_CLOUD_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.OPENSTACK_CLOUD_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.OPENSTACK_CLOUD_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.OPENSTACK_CLOUD_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.OPENSTACK_CLOUD_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.OPENSTACK_CLOUD_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.OPENSTACK_CLOUD_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.OPENSTACK_DOCUMENTATION]: `documentation`,
  [PageMap.OPENSTACK_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.OPENSTACK_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.OPENSTACK_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.OPENSTACK_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.OPENSTACK_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.OPENSTACK_ARCHIVED]: `archived`,
};

export const VMwareRoutePath: Dictionary<string> = {
  [PageMap.VMWARE_VCENTER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.VMWARE_VCENTER_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.VMWARE_VCENTER_VIEW_HOSTS]: `${RouteParams.ModelID}/hosts`,
  [PageMap.VMWARE_VCENTER_VIEW_HOST_DETAIL]: `${RouteParams.ModelID}/hosts/${RouteParams.SubModelID}`,
  [PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINES]: `${RouteParams.ModelID}/virtual-machines`,
  [PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINE_DETAIL]: `${RouteParams.ModelID}/virtual-machines/${RouteParams.SubModelID}`,
  [PageMap.VMWARE_VCENTER_VIEW_DATASTORES]: `${RouteParams.ModelID}/datastores`,
  [PageMap.VMWARE_VCENTER_VIEW_DATASTORE_DETAIL]: `${RouteParams.ModelID}/datastores/${RouteParams.SubModelID}`,
  [PageMap.VMWARE_VCENTER_VIEW_CLUSTERS]: `${RouteParams.ModelID}/clusters`,
  [PageMap.VMWARE_VCENTER_VIEW_CLUSTER_DETAIL]: `${RouteParams.ModelID}/clusters/${RouteParams.SubModelID}`,
  [PageMap.VMWARE_VCENTER_VIEW_RESOURCE_POOLS]: `${RouteParams.ModelID}/resource-pools`,
  [PageMap.VMWARE_VCENTER_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.VMWARE_VCENTER_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.VMWARE_VCENTER_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.VMWARE_VCENTER_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.VMWARE_VCENTER_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.VMWARE_VCENTER_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.VMWARE_VCENTER_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.VMWARE_VCENTER_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.VMWARE_VCENTER_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.VMWARE_VCENTER_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.VMWARE_VCENTER_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.VMWARE_VCENTER_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.VMWARE_VCENTER_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.VMWARE_VCENTER_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.VMWARE_VCENTER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.VMWARE_VCENTER_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.VMWARE_DOCUMENTATION]: `documentation`,
  [PageMap.VMWARE_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.VMWARE_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.VMWARE_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.VMWARE_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.VMWARE_SETTINGS_HEALTH_RULES]: "settings/health-rules",
  [PageMap.VMWARE_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.VMWARE_ARCHIVED]: `archived`,
};

/*
 * An XCP-ng pool's pages, under /xcp-ng. A host's, a VM's and a storage
 * repository's own page is keyed by the object's XAPI UUID
 * (XcpNgResource.externalId) as :subModelId, which never changes when the
 * object is renamed in Xen Orchestra.
 */
export const XcpNgRoutePath: Dictionary<string> = {
  [PageMap.XCP_NG_POOL_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.XCP_NG_POOL_VIEW_HOSTS]: `${RouteParams.ModelID}/hosts`,
  [PageMap.XCP_NG_POOL_VIEW_HOST_DETAIL]: `${RouteParams.ModelID}/hosts/${RouteParams.SubModelID}`,
  [PageMap.XCP_NG_POOL_VIEW_VMS]: `${RouteParams.ModelID}/vms`,
  [PageMap.XCP_NG_POOL_VIEW_VM_DETAIL]: `${RouteParams.ModelID}/vms/${RouteParams.SubModelID}`,
  [PageMap.XCP_NG_POOL_VIEW_STORAGE]: `${RouteParams.ModelID}/storage`,
  [PageMap.XCP_NG_POOL_VIEW_STORAGE_DETAIL]: `${RouteParams.ModelID}/storage/${RouteParams.SubModelID}`,
  [PageMap.XCP_NG_POOL_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.XCP_NG_POOL_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.XCP_NG_POOL_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.XCP_NG_POOL_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.XCP_NG_POOL_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.XCP_NG_POOL_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.XCP_NG_POOL_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.XCP_NG_POOL_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.XCP_NG_POOL_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.XCP_NG_POOL_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.XCP_NG_POOL_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.XCP_NG_POOL_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.XCP_NG_POOL_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.XCP_NG_POOL_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.XCP_NG_POOL_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.XCP_NG_POOL_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.XCP_NG_POOL_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.XCP_NG_DOCUMENTATION]: `documentation`,
  [PageMap.XCP_NG_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.XCP_NG_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.XCP_NG_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.XCP_NG_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.XCP_NG_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.XCP_NG_POOLS_ARCHIVED]: `archived`,
  [PageMap.XCP_NG_CONNECTIONS]: `connections`,
  [PageMap.XCP_NG_CONNECTION_VIEW]: `connections/${RouteParams.ModelID}`,
};

export const IoTRoutePath: Dictionary<string> = {
  [PageMap.IOT_FLEET_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.IOT_FLEET_VIEW_DEVICES]: `${RouteParams.ModelID}/devices`,
  [PageMap.IOT_FLEET_VIEW_DEVICE_REGISTRY]: `${RouteParams.ModelID}/device-registry`,
  [PageMap.IOT_FLEET_VIEW_DEVICE_DETAIL]: `${RouteParams.ModelID}/devices/${RouteParams.SubModelID}`,
  [PageMap.IOT_FLEET_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.IOT_FLEET_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.IOT_FLEET_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.IOT_FLEET_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.IOT_FLEET_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.IOT_FLEET_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.IOT_FLEET_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.IOT_FLEET_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.IOT_FLEET_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.IOT_FLEET_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.IOT_FLEET_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.IOT_DOCUMENTATION]: `documentation`,
  [PageMap.IOT_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.IOT_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.IOT_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.IOT_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.IOT_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.IOT_ARCHIVED]: `archived`,
};

export const DockerSwarmRoutePath: Dictionary<string> = {
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_NODES]: `${RouteParams.ModelID}/nodes`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_NODE_DETAIL]: `${RouteParams.ModelID}/nodes/${RouteParams.SubModelID}`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SERVICES]: `${RouteParams.ModelID}/services`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SERVICE_DETAIL]: `${RouteParams.ModelID}/services/${RouteParams.SubModelID}`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_TASKS]: `${RouteParams.ModelID}/tasks`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_TASK_DETAIL]: `${RouteParams.ModelID}/tasks/${RouteParams.SubModelID}`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_STACKS]: `${RouteParams.ModelID}/stacks`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_NETWORKS]: `${RouteParams.ModelID}/networks`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SECRETS]: `${RouteParams.ModelID}/secrets`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_CONFIGS]: `${RouteParams.ModelID}/configs`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_VOLUMES]: `${RouteParams.ModelID}/volumes`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.DOCKER_SWARM_DOCUMENTATION]: `documentation`,
  [PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.DOCKER_SWARM_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.DOCKER_SWARM_ARCHIVED]: `archived`,
};

export const CephRoutePath: Dictionary<string> = {
  [PageMap.CEPH_CLUSTER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.CEPH_CLUSTER_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.CEPH_CLUSTER_VIEW_OSDS]: `${RouteParams.ModelID}/osds`,
  [PageMap.CEPH_CLUSTER_VIEW_OSD_DETAIL]: `${RouteParams.ModelID}/osds/${RouteParams.SubModelID}`,
  [PageMap.CEPH_CLUSTER_VIEW_POOLS]: `${RouteParams.ModelID}/pools`,
  [PageMap.CEPH_CLUSTER_VIEW_POOL_DETAIL]: `${RouteParams.ModelID}/pools/${RouteParams.SubModelID}`,
  [PageMap.CEPH_CLUSTER_VIEW_DAEMONS]: `${RouteParams.ModelID}/daemons`,
  [PageMap.CEPH_CLUSTER_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.CEPH_CLUSTER_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.CEPH_CLUSTER_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.CEPH_CLUSTER_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.CEPH_CLUSTER_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.CEPH_CLUSTER_VIEW_CLUSTER_LOG]: `${RouteParams.ModelID}/cluster-log`,
  [PageMap.CEPH_CLUSTER_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.CEPH_CLUSTER_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.CEPH_CLUSTER_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.CEPH_CLUSTER_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.CEPH_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.CEPH_CLUSTER_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.CEPH_CLUSTER_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.CEPH_CLUSTER_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.CEPH_CLUSTER_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.CEPH_CLUSTER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.CEPH_CLUSTER_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.CEPH_DOCUMENTATION]: `documentation`,
  [PageMap.CEPH_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.CEPH_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.CEPH_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.CEPH_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.CEPH_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.CEPH_ARCHIVED]: `archived`,
};

/*
 * Detail routes (volumes/:subModelId, hosts/:subModelId, ...) carry the
 * StorageArrayResource externalId — the object's own name on the array —
 * percent-encoded as one path segment: FlashArray volume names contain `/`
 * (volume groups) and `::` (pods).
 */
export const StorageArrayRoutePath: Dictionary<string> = {
  [PageMap.STORAGE_ARRAY_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.STORAGE_ARRAY_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.STORAGE_ARRAY_VIEW_VOLUMES]: `${RouteParams.ModelID}/volumes`,
  [PageMap.STORAGE_ARRAY_VIEW_VOLUME_DETAIL]: `${RouteParams.ModelID}/volumes/${RouteParams.SubModelID}`,
  [PageMap.STORAGE_ARRAY_VIEW_HOSTS]: `${RouteParams.ModelID}/hosts`,
  [PageMap.STORAGE_ARRAY_VIEW_HOST_DETAIL]: `${RouteParams.ModelID}/hosts/${RouteParams.SubModelID}`,
  [PageMap.STORAGE_ARRAY_VIEW_REPLICATION]: `${RouteParams.ModelID}/replication`,
  [PageMap.STORAGE_ARRAY_VIEW_HARDWARE]: `${RouteParams.ModelID}/hardware`,
  [PageMap.STORAGE_ARRAY_VIEW_DIRECTORIES]: `${RouteParams.ModelID}/directories`,
  // A kind a platform has of its own, by its name (StorageArrayPlatform.kindDefinitions).
  [PageMap.STORAGE_ARRAY_VIEW_INVENTORY]: `${RouteParams.ModelID}/inventory/${RouteParams.SubModelID}`,
  /*
   * One part of such a kind (a NetApp aggregate), under its kind's list:
   * the part's externalId, percent-encoded, is the last segment.
   */
  [PageMap.STORAGE_ARRAY_VIEW_INVENTORY_PART]: `${RouteParams.ModelID}/inventory/${RouteParams.SubModelID}/${RouteParams.PartID}`,
  [PageMap.STORAGE_ARRAY_VIEW_FILE_SYSTEMS]: `${RouteParams.ModelID}/file-systems`,
  [PageMap.STORAGE_ARRAY_VIEW_FILE_SYSTEM_DETAIL]: `${RouteParams.ModelID}/file-systems/${RouteParams.SubModelID}`,
  [PageMap.STORAGE_ARRAY_VIEW_BUCKETS]: `${RouteParams.ModelID}/buckets`,
  [PageMap.STORAGE_ARRAY_VIEW_BUCKET_DETAIL]: `${RouteParams.ModelID}/buckets/${RouteParams.SubModelID}`,
  [PageMap.STORAGE_ARRAY_VIEW_INSIGHTS]: `${RouteParams.ModelID}/insights`,
  [PageMap.STORAGE_ARRAY_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.STORAGE_ARRAY_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.STORAGE_ARRAY_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.STORAGE_ARRAY_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.STORAGE_ARRAY_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.STORAGE_ARRAY_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.STORAGE_ARRAY_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.STORAGE_ARRAY_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.STORAGE_ARRAY_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.STORAGE_ARRAY_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.STORAGE_ARRAY_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.STORAGE_ARRAY_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.STORAGE_ARRAYS_DOCUMENTATION]: `documentation`,
  [PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.STORAGE_ARRAYS_SETTINGS_RULES_AUDIT_LOGS]:
    "settings/rules-audit-logs",
  [PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.STORAGE_ARRAYS_ARCHIVED]: `archived`,
  [PageMap.STORAGE_ARRAYS_CONNECTIONS]: `connections`,
  [PageMap.STORAGE_ARRAYS_CONNECTION_VIEW]: `connections/${RouteParams.ModelID}`,
};

export const HostRoutePath: Dictionary<string> = {
  [PageMap.HOST_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.HOST_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.HOST_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.HOST_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.HOST_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.HOST_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.HOST_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.HOST_VIEW_PROCESSES]: `${RouteParams.ModelID}/processes`,
  [PageMap.HOST_VIEW_PROCESS_VIEW]: `${RouteParams.ModelID}/processes/${RouteParams.SubModelID}`,
  [PageMap.HOST_VIEW_SERVICES]: `${RouteParams.ModelID}/services`,
  [PageMap.HOST_VIEW_SERVICE_VIEW]: `${RouteParams.ModelID}/services/${RouteParams.SubModelID}`,
  [PageMap.HOST_VIEW_SYSTEMD_UNITS]: `${RouteParams.ModelID}/systemd`,
  [PageMap.HOST_VIEW_SYSTEMD_UNIT_VIEW]: `${RouteParams.ModelID}/systemd/${RouteParams.SubModelID}`,
  [PageMap.HOST_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.HOST_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.HOST_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.HOST_VIEW_PROFILES]: `${RouteParams.ModelID}/profiles`,
  [PageMap.HOST_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.HOST_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.HOST_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.HOST_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.HOST_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.HOST_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.HOST_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.HOST_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.HOST_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.HOST_DOCUMENTATION]: `documentation`,
  [PageMap.HOST_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.HOST_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.HOST_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.HOST_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.HOST_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.HOST_ARCHIVED]: `archived`,
  [PageMap.HOST_COLLECTOR_CONFIGS]: `collector-configs`,
  [PageMap.HOST_COLLECTOR_CONFIG_VIEW]: `collector-configs/${RouteParams.ModelID}`,
  [PageMap.HOST_CREDENTIAL_PROFILES]: `credential-profiles`,
};

export const ServerlessRoutePath: Dictionary<string> = {
  [PageMap.SERVERLESS_FUNCTION_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_INSTANCES]: `${RouteParams.ModelID}/instances`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.SERVERLESS_FUNCTION_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.SERVERLESS_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.SERVERLESS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.SERVERLESS_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.SERVERLESS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.SERVERLESS_ARCHIVED]: `archived`,
};

/*
 * App Platforms, relative to …/app-platforms/: its Overview at the mount
 * itself, the environments list at environments/, an environment's pages
 * at its id (as a Cloud resource's are at …/cloud/:id), and its settings
 * and archived list beside them.
 */
export const AppPlatformsRoutePath: Dictionary<string> = {
  [PageMap.APP_PLATFORMS_ENVIRONMENTS]: `environments`,
  [PageMap.APP_PLATFORMS_APPS]: `apps`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APPS]: `${RouteParams.ModelID}/apps`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APP_DETAIL]: `${RouteParams.ModelID}/apps/${RouteParams.SubModelID}`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_INSTANCES]: `${RouteParams.ModelID}/instances`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.APP_PLATFORMS_ARCHIVED]: `archived`,
};

export const CloudRoutePath: Dictionary<string> = {
  [PageMap.CLOUD_RESOURCE_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.CLOUD_RESOURCE_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.CLOUD_RESOURCE_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.CLOUD_RESOURCE_VIEW_SECURITY_EVENTS]: `${RouteParams.ModelID}/security-events`,
  [PageMap.CLOUD_RESOURCE_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.CLOUD_RESOURCE_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.CLOUD_RESOURCE_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.CLOUD_RESOURCE_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.CLOUD_RESOURCE_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.CLOUD_RESOURCE_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.CLOUD_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.CLOUD_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.CLOUD_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.CLOUD_SETTINGS_SAVINGS_AI_RULES]: `settings/savings-ai-rules`,
  [PageMap.CLOUD_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.CLOUD_ARCHIVED]: `archived`,
  [PageMap.CLOUD_MONITORED_RESOURCES]: `resources`,
  [PageMap.CLOUD_CONNECT]: `connect`,
  [PageMap.CLOUD_COSTS]: `costs`,
  [PageMap.CLOUD_SAVINGS]: `savings`,
  [PageMap.CLOUD_COMMITMENTS]: `commitments`,
  [PageMap.CLOUD_SCHEDULES]: `schedules`,
  [PageMap.CLOUD_BUDGETS]: `budgets`,
  [PageMap.CLOUD_BUDGET_VIEW]: `budgets/${RouteParams.ModelID}`,
  [PageMap.CLOUD_FORECAST]: `forecast`,
  [PageMap.CLOUD_REPORTS]: `reports`,
  [PageMap.CLOUD_SETTINGS_COSTS]: `settings/costs`,
  [PageMap.CLOUD_COST_GROUPS]: `cost-groups`,
  [PageMap.CLOUD_COST_VIEW]: `cost-groups/${RouteParams.ModelID}`,
  [PageMap.CLOUD_COST_GROUP_VIEW]: `cost-groups/${RouteParams.ModelID}/groups/${RouteParams.SubModelID}`,
  [PageMap.CLOUD_TAGS]: `tags`,
  [PageMap.CLOUD_RESOURCE_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.CLOUD_RESOURCE_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.CLOUD_RESOURCE_VIEW_CHANGES]: `${RouteParams.ModelID}/changes`,
  [PageMap.CLOUD_RESOURCE_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.CLOUD_RESOURCE_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.CLOUD_RESOURCE_VIEW_DATA_SECURITY]: `${RouteParams.ModelID}/data-security`,
  [PageMap.CLOUD_RESOURCE_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.CLOUD_ACCOUNTS]: `accounts`,
  [PageMap.CLOUD_ACCOUNT_VIEW]: `accounts/${RouteParams.ModelID}`,
  [PageMap.CLOUD_ACCOUNT_VIEW_RESOURCES]: `accounts/${RouteParams.ModelID}/resources`,
  [PageMap.CLOUD_ACCOUNT_VIEW_CHANGES]: `accounts/${RouteParams.ModelID}/changes`,
  [PageMap.CLOUD_ACCOUNT_VIEW_TOPOLOGY]: `accounts/${RouteParams.ModelID}/topology`,
  [PageMap.CLOUD_ACCOUNT_VIEW_SETTINGS]: `accounts/${RouteParams.ModelID}/settings`,
  [PageMap.CLOUD_ACCOUNT_VIEW_AUDIT_LOGS]: `accounts/${RouteParams.ModelID}/audit-logs`,
  [PageMap.CLOUD_ACCOUNT_VIEW_DELETE]: `accounts/${RouteParams.ModelID}/delete`,
  [PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT]: `accounts/${RouteParams.ModelID}/ai/agent`,
  [PageMap.CLOUD_ACCOUNT_VIEW_AI_LOGS]: `accounts/${RouteParams.ModelID}/ai/logs`,
  [PageMap.CLOUD_ACCOUNT_VIEW_FEED]: `accounts/${RouteParams.ModelID}/feed`,
  [PageMap.CLOUD_ACCOUNT_VIEW_COSTS]: `accounts/${RouteParams.ModelID}/costs`,
  [PageMap.CLOUD_ACCOUNT_VIEW_TAGS]: `accounts/${RouteParams.ModelID}/tags`,
  [PageMap.CLOUD_ACCOUNT_VIEW_RECOMMENDATIONS]: `accounts/${RouteParams.ModelID}/recommendations`,
};

export const DatabaseRoutePath: Dictionary<string> = {
  [PageMap.DATABASE_SERVER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.DATABASE_SERVER_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.DATABASE_SERVER_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.DATABASE_SERVER_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.DATABASE_SERVER_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.DATABASE_SERVER_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE]: `${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.DATABASE_SERVER_VIEW_DATA_SECURITY]: `${RouteParams.ModelID}/data-security`,
  [PageMap.DATABASE_SERVER_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.DATABASE_SERVER_VIEW_FEED]: `${RouteParams.ModelID}/feed`,
  [PageMap.DATABASE_SERVER_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.DATABASE_SERVER_VIEW_ENDPOINTS]: `${RouteParams.ModelID}/endpoints`,
  [PageMap.DATABASE_SERVER_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.DATABASE_SERVER_VIEW_AI_INSIGHTS]: `${RouteParams.ModelID}/ai/insights`,
  [PageMap.DATABASE_SERVER_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai/logs`,
  [PageMap.DATABASE_SERVER_VIEW_AI_AGENT]: `${RouteParams.ModelID}/ai/agent`,
  [PageMap.DATABASE_SERVER_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.DATABASE_SERVER_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATABASE_SERVER_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.DATABASE_SERVER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.DATABASE_DOCUMENTATION]: `documentation`,
  [PageMap.DATABASE_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.DATABASE_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.DATABASE_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.DATABASE_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.DATABASE_ARCHIVED]: `archived`,
};

/*
 * The Queues product, under /queues. The static product pages (archived,
 * documentation, settings/...) sit next to the queue view's `:modelId`;
 * React Router ranks static segments above a dynamic one, so a queue can
 * never be shadowed by them nor they by a queue.
 */
export const MessageQueueRoutePath: Dictionary<string> = {
  [PageMap.MESSAGE_QUEUE_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.MESSAGE_QUEUE_VIEW_TOPOLOGY]: `${RouteParams.ModelID}/topology`,
  [PageMap.MESSAGE_QUEUE_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.MESSAGE_QUEUE_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.MESSAGE_QUEUE_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.MESSAGE_QUEUE_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.MESSAGE_QUEUE_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.MESSAGE_QUEUE_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.MESSAGE_QUEUE_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.MESSAGE_QUEUE_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.MESSAGE_QUEUES_ARCHIVED]: `archived`,
  [PageMap.MESSAGE_QUEUES_DOCUMENTATION]: `documentation`,
  [PageMap.MESSAGE_QUEUES_TOPOLOGY]: `topology`,
  [PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
};

export const RumRoutePath: Dictionary<string> = {
  [PageMap.RUM_APPLICATION_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.RUM_APPLICATION_VIEW_RECOMMENDATIONS]: `${RouteParams.ModelID}/recommendations`,
  [PageMap.RUM_APPLICATION_VIEW_METRICS]: `${RouteParams.ModelID}/metrics`,
  [PageMap.RUM_APPLICATION_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.RUM_APPLICATION_VIEW_TRACES]: `${RouteParams.ModelID}/traces`,
  [PageMap.RUM_APPLICATION_VIEW_CLIENTS]: `${RouteParams.ModelID}/clients`,
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY]: `${RouteParams.ModelID}/session-replay`,
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_VIEW]: `${RouteParams.ModelID}/session-replay/${RouteParams.SubModelID}`,
  /*
   * Deliberately NOT nested under session-replay/. React Router would
   * resolve "session-replay/audit" ahead of "session-replay/:subModelId"
   * only because static segments win, which means a session whose id
   * happened to be "audit" would silently open the audit tab instead of
   * that recording. A sibling path cannot collide at all.
   */
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_AUDIT]: `${RouteParams.ModelID}/session-replay-audit`,
  /*
   * The session list rolled up by person. A hyphenated sibling for the
   * same reason as the audit page: "session-replay/users" would be a
   * session id to the player route above.
   */
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_USERS]: `${RouteParams.ModelID}/session-replay-users`,
  /*
   * Page-to-page journeys drawn from the recordings. Its own top-level
   * segment, so it can never be read as a session id by the player route.
   */
  [PageMap.RUM_APPLICATION_VIEW_USER_FLOWS]: `${RouteParams.ModelID}/user-flows`,
  /*
   * Product analytics (issue #6444): who uses the application and how
   * their sessions go. Top-level hyphenated segments, so neither can be
   * read as a session id by the player route; a person is the users
   * page's child, their key with its colon as a dash.
   */
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_USERS]: `${RouteParams.ModelID}/product-analytics-users`,
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_PERSON]: `${RouteParams.ModelID}/product-analytics-users/${RouteParams.SubModelID}`,
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_SESSIONS]: `${RouteParams.ModelID}/product-analytics-sessions`,
  /*
   * Product analytics events (issue #6444, part two): what people do -
   * events, funnels, retention - and the switch that sends them. The
   * same top-level hyphenated segments as Users and Sessions.
   */
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_EVENTS]: `${RouteParams.ModelID}/product-analytics-events`,
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_FUNNELS]: `${RouteParams.ModelID}/product-analytics-funnels`,
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_RETENTION]: `${RouteParams.ModelID}/product-analytics-retention`,
  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_SETTINGS]: `${RouteParams.ModelID}/product-analytics-settings`,
  /*
   * A sibling of /session-replay rather than a child, for the same reason
   * as the audit page: a child segment would be shadowed by a session
   * whose id happened to be "settings".
   */
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_SETTINGS]: `${RouteParams.ModelID}/session-replay-settings`,
  /*
   * What counts as frustration in this application's sessions (issue
   * #6443). A hyphenated sibling for the same reason as the settings page.
   */
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_FRUSTRATION_SIGNALS]: `${RouteParams.ModelID}/session-replay-frustration-signals`,
  /*
   * Recording health on its own page. A hyphenated sibling for the same
   * reason as the audit page: "session-replay/health" would be a session id
   * to the player route.
   */
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_HEALTH]: `${RouteParams.ModelID}/session-replay-health`,
  /*
   * The setup guide and reference links. A sibling of /session-replay for
   * the same reason as the pages above.
   */
  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_DOCUMENTATION]: `${RouteParams.ModelID}/session-replay-documentation`,
  [PageMap.RUM_APPLICATION_VIEW_DOCUMENTATION]: `${RouteParams.ModelID}/documentation`,
  [PageMap.RUM_APPLICATION_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.RUM_APPLICATION_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.RUM_APPLICATION_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.RUM_SETTINGS_LABEL_RULES]: `settings/label-rules`,
  [PageMap.RUM_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.RUM_SETTINGS_OWNER_RULES]: `settings/owner-rules`,
  [PageMap.RUM_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  /*
   * Project-shaped session replay controls (master switch, targeted
   * capture, installation test). Under settings/ rather than at the top
   * level so it cannot be shadowed by an application whose id happened to
   * be "session-replay".
   */
  [PageMap.RUM_SETTINGS_SESSION_REPLAY]: `settings/session-replay`,
  [PageMap.RUM_ARCHIVED]: `archived`,
};

export const WorkflowRoutePath: Dictionary<string> = {
  [PageMap.WORKFLOWS_LOGS]: "logs",
  [PageMap.WORKFLOWS_ARCHIVED]: "archived",
  [PageMap.WORKFLOWS_VARIABLES]: "variables",
  [PageMap.WORKFLOWS_VARIABLE_VIEW]: `variables/${RouteParams.ModelID}`,
  [PageMap.WORKFLOW_VARIABLES]: `${RouteParams.ModelID}/variables`,
  [PageMap.WORKFLOW_VARIABLE_VIEW]: `${RouteParams.ModelID}/variables/${RouteParams.SubModelID}`,
  [PageMap.WORKFLOW_BUILDER]: `${RouteParams.ModelID}/builder`,
  [PageMap.WORKFLOW_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.WORKFLOW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.WORKFLOW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.WORKFLOW_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.WORKFLOW_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.WORKFLOW_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.WORKFLOWS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.WORKFLOWS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.WORKFLOWS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.WORKFLOWS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
};

export const RunbookRoutePath: Dictionary<string> = {
  [PageMap.RUNBOOKS_EXECUTIONS]: "executions",
  [PageMap.RUNBOOKS_VARIABLES]: "settings/variables",
  [PageMap.RUNBOOKS_RUNNERS]: "runners",
  [PageMap.RUNBOOKS_RUNNER_VIEW]: `runners/${RouteParams.ModelID}`,
  [PageMap.RUNBOOK_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.RUNBOOK_VIEW_STEPS]: `${RouteParams.ModelID}/steps`,
  [PageMap.RUNBOOK_VIEW_EXECUTIONS]: `${RouteParams.ModelID}/executions`,
  [PageMap.RUNBOOK_VIEW_EXECUTION]: `${RouteParams.ModelID}/executions/${RouteParams.SubModelID}`,
  [PageMap.RUNBOOK_VIEW_TRIGGERS]: `${RouteParams.ModelID}/triggers`,
  [PageMap.RUNBOOK_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.RUNBOOK_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.RUNBOOK_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.RUNBOOK_VIEW_VARIABLES]: `${RouteParams.ModelID}/variables`,
  [PageMap.RUNBOOK_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.RUNBOOKS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.RUNBOOKS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.RUNBOOKS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.RUNBOOKS_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.RUNBOOKS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
};

/*
 * The Forms product, under /forms: the list is the mount itself, a form's
 * builder is its bare id, and its other pages hang off that.
 */
export const FormsRoutePath: Dictionary<string> = {
  [PageMap.FORMS_SUBMISSIONS]: "submissions",
  [PageMap.FORM_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.FORM_VIEW_TEMPLATES]: `${RouteParams.ModelID}/templates`,
  [PageMap.FORM_VIEW_ON_SUBMIT]: `${RouteParams.ModelID}/on-submit`,
  [PageMap.FORM_VIEW_SHARE]: `${RouteParams.ModelID}/share`,
  [PageMap.FORM_VIEW_CUSTOM_DOMAINS]: `${RouteParams.ModelID}/custom-domains`,
  [PageMap.FORM_VIEW_PRIVATE_USERS]: `${RouteParams.ModelID}/private-users`,
  [PageMap.FORM_VIEW_SINGLE_SIGN_ON]: `${RouteParams.ModelID}/single-sign-on`,
  [PageMap.FORM_VIEW_SUBMISSIONS]: `${RouteParams.ModelID}/submissions`,
  [PageMap.FORM_VIEW_DUPLICATE]: `${RouteParams.ModelID}/duplicate`,
  [PageMap.FORM_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.FORM_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
};

/*
 * The static "autonomy" and "settings" segments must be declared alongside
 * the dynamic ":id" segment — the router ranks static segments higher, so
 * /ai/insights/autonomy and /ai/insights/settings never fall through to the
 * insight detail page.
 */
export const AIInsightsRoutePath: Dictionary<string> = {
  [PageMap.AI_INSIGHTS_CLOSED_LOOP]: "autonomy",
  [PageMap.AI_INSIGHTS_SETTINGS]: "settings",
  [PageMap.AI_INSIGHT_VIEW]: `${RouteParams.ModelID}`,
};

// Logs product routes
export const LogsRoutePath: Dictionary<string> = {
  [PageMap.LOGS]: "",
  [PageMap.LOGS_INSIGHTS]: "insights",
  [PageMap.LOGS_DOCUMENTATION]: "documentation",
  [PageMap.LOGS_SETTINGS_PIPELINES]: "settings/pipelines",
  [PageMap.LOGS_SETTINGS_PIPELINE_VIEW]: `settings/pipelines/${RouteParams.ModelID}`,
  [PageMap.LOGS_SETTINGS_DROP_FILTERS]: "settings/drop-filters",
  [PageMap.LOGS_SETTINGS_DROP_FILTER_VIEW]: `settings/drop-filters/${RouteParams.ModelID}`,
  [PageMap.LOGS_SETTINGS_SCRUB_RULES]: "settings/scrub-rules",
  [PageMap.LOGS_SETTINGS_RECORDING_RULES]: "settings/recording-rules",
  [PageMap.LOGS_AI_INSIGHTS]: "ai/insights",
  [PageMap.LOGS_AI_INSIGHT_VIEW]: `ai/insights/${RouteParams.ModelID}`,
  [PageMap.LOGS_AI_ACTIVITY]: "ai/activity",
  [PageMap.LOGS_AI_SETTINGS]: "ai/settings",
};

// Security Events product routes
export const SecurityEventsRoutePath: Dictionary<string> = {
  [PageMap.SECURITY_EVENTS]: "",
  [PageMap.SECURITY_EVENTS_CORRELATE]: "correlate",
  [PageMap.SECURITY_EVENTS_CAMPAIGNS]: "campaigns",
  // A hunt's page is one level under the list, by its id: its search, opened.
  [PageMap.SECURITY_EVENTS_HUNTS]: "hunts",
  [PageMap.SECURITY_EVENTS_HUNT_VIEW]: `hunts/${RouteParams.ModelID}`,
  // Beside the hunts, not under them: hunts/<id> is a hunt's page.
  [PageMap.SECURITY_EVENTS_HUNT_LIBRARY]: "hunt-library",
  [PageMap.SECURITY_EVENTS_DETECTION_RULES]: "detection-rules",
  [PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS]: "rule-exceptions",
  // A watchlist's page is one level under the list, by its id.
  [PageMap.SECURITY_EVENTS_WATCHLISTS]: "watchlists",
  [PageMap.SECURITY_EVENTS_WATCHLIST_VIEW]: `watchlists/${RouteParams.ModelID}`,
  [PageMap.SECURITY_EVENTS_MONITORS]: "monitors",
  [PageMap.SECURITY_EVENTS_CONNECTIONS]: "connections",
  [PageMap.SECURITY_EVENTS_THREAT_INTEL]: "threat-intel",
  [PageMap.SECURITY_EVENTS_DOCUMENTATION]: "documentation",
  [PageMap.SECURITY_EVENTS_OVERVIEW]: "overview",
  [PageMap.SECURITY_EVENTS_ENTITIES]: "entities",
  /*
   * An entity's page is one level under the list, its value in the query
   * (?value=): any user, host or address, whatever it holds.
   */
  [PageMap.SECURITY_EVENTS_ENTITY_RISK]: "entity-risk",
  [PageMap.SECURITY_EVENTS_ENTITY_RISK_VIEW]: "entity-risk/entity",
  [PageMap.SECURITY_EVENTS_RULE_LIBRARY]: "rule-library",
  [PageMap.SECURITY_EVENTS_ATTACK_COVERAGE]: "attack-coverage",
  /*
   * The case queue's pages. The open cases keep the queue's old address, so
   * a link to it lands where it always did; the others sit beside a case's
   * own page (cases/:id), which react-router ranks below these words.
   */
  [PageMap.SECURITY_CASES]: "cases",
  [PageMap.SECURITY_CASES_ASSIGNED_TO_ME]: "cases/assigned-to-me",
  [PageMap.SECURITY_CASES_UNASSIGNED]: "cases/unassigned",
  [PageMap.SECURITY_CASES_CLOSED]: "cases/closed",
  [PageMap.SECURITY_CASES_ALL]: "cases/all",
  [PageMap.SECURITY_CASE_VIEW]: `cases/${RouteParams.ModelID}`,
  /*
   * A case's own pages, one level under it, as an incident's are under
   * incidents/:id. The case's address stays its Overview, so every link
   * to a case lands where it always did.
   */
  [PageMap.SECURITY_CASE_VIEW_TIMELINE]: `cases/${RouteParams.ModelID}/timeline`,
  [PageMap.SECURITY_CASE_VIEW_STORY]: `cases/${RouteParams.ModelID}/story`,
  [PageMap.SECURITY_CASE_VIEW_DETECTIONS]: `cases/${RouteParams.ModelID}/detections`,
  [PageMap.SECURITY_CASE_VIEW_ENTITIES]: `cases/${RouteParams.ModelID}/entities`,
  [PageMap.SECURITY_CASE_VIEW_CONNECTED_SIGNALS]: `cases/${RouteParams.ModelID}/connected-signals`,
  [PageMap.SECURITY_CASE_VIEW_EVIDENCE]: `cases/${RouteParams.ModelID}/evidence`,
  [PageMap.SECURITY_CASE_VIEW_TASKS]: `cases/${RouteParams.ModelID}/tasks`,
  [PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS]: `cases/${RouteParams.ModelID}/playbook-runs`,
  [PageMap.SECURITY_CASE_VIEW_NOTES]: `cases/${RouteParams.ModelID}/notes`,
  [PageMap.SECURITY_CASE_VIEW_CUSTOM_FIELDS]: `cases/${RouteParams.ModelID}/custom-fields`,
  [PageMap.SECURITY_CASE_VIEW_AUDIT_LOGS]: `cases/${RouteParams.ModelID}/audit-logs`,
  [PageMap.SECURITY_CASE_VIEW_DELETE]: `cases/${RouteParams.ModelID}/delete`,
  [PageMap.SECURITY_PLAYBOOKS]: "playbooks",
  [PageMap.SECURITY_PLAYBOOK_VIEW]: `playbooks/${RouteParams.ModelID}`,
  /*
   * The runs waiting for an approval keep the runs page's old address (it
   * opened on them); every run is one level down, as every case is.
   */
  [PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL]: "playbook-runs",
  [PageMap.SECURITY_PLAYBOOK_RUNS]: "playbook-runs/all",
  // The policies that challenge or block as a detection is made (#10350).
  [PageMap.SECURITY_AUTOMATIC_RESPONSE]: "automatic-response",
  [PageMap.SECURITY_BLOCKLIST]: "blocklist",
  // The secret URLs firewalls read the blocklist from (#10345), under the Blocklist.
  [PageMap.SECURITY_BLOCKLIST_FEEDS]: "blocklist/feeds",
  [PageMap.SECURITY_BLOCKLIST_FEED_VIEW]: `blocklist/feeds/${RouteParams.ModelID}`,
  [PageMap.SECURITY_PROTECTED_ENTITIES]: "protected-entities",
  // Workspace, at the addresses every product's Workspace pages have.
  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK]:
    "workspace-connection-slack",
  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX]:
    "workspace-connection-matrix",
  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTIONS]: "workspace-connections",
  // AI, at the address Incidents' and Alerts' AI settings pages have.
  [PageMap.SECURITY_EVENTS_SETTINGS_AI]: "ai/settings",
  // Settings, at the addresses every product's settings pages have.
  [PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES]:
    "settings/case-priorities",
  [PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS]:
    "settings/response-targets",
  [PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES]: "settings/case-statuses",
  [PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING]: "settings/risk-scoring",
  [PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS]:
    "settings/erasure-requests",
  [PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
  [PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES]: "settings/note-templates",
  [PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATE_VIEW]: `settings/note-templates/${RouteParams.ModelID}`,
  [PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING]: "settings/numbering",
};

/*
 * Data Security product routes. The product's own address opens its
 * Overview. A store's pages and an issue's pages are one level under the
 * store or the issue, as an incident's are under incidents/:id; the
 * archived stores' page is a word, which react-router ranks above a
 * store's id.
 */
export const DataSecurityRoutePath: Dictionary<string> = {
  [PageMap.DATA_SECURITY]: "",
  [PageMap.DATA_SECURITY_OVERVIEW]: "overview",
  [PageMap.DATA_SECURITY_STORES]: "stores",
  [PageMap.DATA_SECURITY_STORES_ARCHIVED]: "stores/archived",
  [PageMap.DATA_SECURITY_STORE_VIEW]: `stores/${RouteParams.ModelID}`,
  [PageMap.DATA_SECURITY_STORE_VIEW_INSIDE]: `stores/${RouteParams.ModelID}/inside`,
  [PageMap.DATA_SECURITY_STORE_VIEW_ACCESS]: `stores/${RouteParams.ModelID}/access`,
  [PageMap.DATA_SECURITY_STORE_VIEW_ISSUES]: `stores/${RouteParams.ModelID}/issues`,
  [PageMap.DATA_SECURITY_STORE_VIEW_FLOWS]: `stores/${RouteParams.ModelID}/flows`,
  [PageMap.DATA_SECURITY_STORE_VIEW_SCANS]: `stores/${RouteParams.ModelID}/scans`,
  [PageMap.DATA_SECURITY_STORE_VIEW_TIMELINE]: `stores/${RouteParams.ModelID}/timeline`,
  [PageMap.DATA_SECURITY_STORE_VIEW_OWNERS]: `stores/${RouteParams.ModelID}/owners`,
  [PageMap.DATA_SECURITY_STORE_VIEW_SETTINGS]: `stores/${RouteParams.ModelID}/settings`,
  [PageMap.DATA_SECURITY_STORE_VIEW_IMPACT_ASSESSMENT]: `stores/${RouteParams.ModelID}/impact-assessment`,
  [PageMap.DATA_SECURITY_STORE_VIEW_AUDIT_LOGS]: `stores/${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATA_SECURITY_STORE_VIEW_DELETE]: `stores/${RouteParams.ModelID}/delete`,
  [PageMap.DATA_SECURITY_ISSUES]: "issues",
  [PageMap.DATA_SECURITY_ISSUE_VIEW]: `issues/${RouteParams.ModelID}`,
  [PageMap.DATA_SECURITY_ISSUE_VIEW_TIMELINE]: `issues/${RouteParams.ModelID}/timeline`,
  [PageMap.DATA_SECURITY_ISSUE_VIEW_AUDIT_LOGS]: `issues/${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATA_SECURITY_ISSUE_VIEW_DELETE]: `issues/${RouteParams.ModelID}/delete`,
  [PageMap.DATA_SECURITY_AI]: "ai",
  [PageMap.DATA_SECURITY_SENSITIVE_DATA]: "sensitive-data",
  [PageMap.DATA_SECURITY_TELEMETRY]: "telemetry",
  [PageMap.DATA_SECURITY_FLOWS]: "flows",
  [PageMap.DATA_SECURITY_ACCESS]: "access",
  [PageMap.DATA_SECURITY_IDENTITY_VIEW]: `access/${RouteParams.ModelID}`,
  [PageMap.DATA_SECURITY_COMPLIANCE]: "compliance",
  [PageMap.DATA_SECURITY_REVIEW_DRAFTS]: "compliance/review-drafts",
  [PageMap.DATA_SECURITY_AUDIT_EVIDENCE]: "compliance/audit-evidence",
  [PageMap.DATA_SECURITY_SCANS]: "scans",
  [PageMap.DATA_SECURITY_SETTINGS_DATA_TYPES]: "settings/data-types",
  [PageMap.DATA_SECURITY_SETTINGS_CHECKS]: "settings/checks",
  [PageMap.DATA_SECURITY_SETTINGS_RESIDENCY]: "settings/residency",
  [PageMap.DATA_SECURITY_SETTINGS_SCANNING]: "settings/scanning",
  [PageMap.DATA_SECURITY_SETTINGS_AI]: "settings/ai",
  [PageMap.DATA_SECURITY_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.DATA_SECURITY_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.DATA_SECURITY_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.DATA_SECURITY_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.DATA_SECURITY_DOCUMENTATION]: "documentation",
};

// Data Observability product routes
export const DataObservabilityRoutePath: Dictionary<string> = {
  [PageMap.DATA_OBSERVABILITY]: "",
  [PageMap.DATA_OBSERVABILITY_OVERVIEW]: "overview",
  [PageMap.DATA_OBSERVABILITY_TABLES]: "tables",
  [PageMap.DATA_OBSERVABILITY_TABLES_DROPPED]: "tables/dropped",
  [PageMap.DATA_OBSERVABILITY_TABLES_UNUSED]: "tables/unused",
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW]: `tables/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_COLUMNS]: `tables/${RouteParams.ModelID}/columns`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_METRICS]: `tables/${RouteParams.ModelID}/metrics`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_TIMELINE]: `tables/${RouteParams.ModelID}/timeline`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SERVICES]: `tables/${RouteParams.ModelID}/services`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_CHECKS]: `tables/${RouteParams.ModelID}/checks`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_LINEAGE]: `tables/${RouteParams.ModelID}/lineage`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_OWNERS]: `tables/${RouteParams.ModelID}/owners`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SETTINGS]: `tables/${RouteParams.ModelID}/settings`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_AUDIT_LOGS]: `tables/${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_DELETE]: `tables/${RouteParams.ModelID}/delete`,
  [PageMap.DATA_OBSERVABILITY_STORES]: "stores",
  [PageMap.DATA_OBSERVABILITY_STORE_VIEW]: `stores/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_TABLES]: `stores/${RouteParams.ModelID}/tables`,
  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_RECOMMENDATIONS]: `stores/${RouteParams.ModelID}/recommendations`,
  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_SETTINGS]: `stores/${RouteParams.ModelID}/settings`,
  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_AUDIT_LOGS]: `stores/${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATA_OBSERVABILITY_SCHEMA_CHANGES]: "schema-changes",
  [PageMap.DATA_OBSERVABILITY_CHECKS]: "checks",
  [PageMap.DATA_OBSERVABILITY_PIPELINES]: "pipelines",
  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW]: `pipelines/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_RECOMMENDATIONS]: `pipelines/${RouteParams.ModelID}/recommendations`,
  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_OWNERS]: `pipelines/${RouteParams.ModelID}/owners`,
  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_CIRCUIT_BREAKER]: `pipelines/${RouteParams.ModelID}/circuit-breaker`,
  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_AUDIT_LOGS]: `pipelines/${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATA_OBSERVABILITY_ISSUES]: "issues",
  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCTS]: "data-products",
  [PageMap.DATA_OBSERVABILITY_RECONCILIATIONS]: "reconciliations",
  [PageMap.DATA_OBSERVABILITY_SETTINGS]: "settings",
  [PageMap.DATA_OBSERVABILITY_STORAGE_PATHS]: "storage-paths",
  [PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_SETTINGS_PIPELINE_OWNER_RULE_VIEW]: `settings/owner-rules/pipelines/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_BI_DASHBOARDS]: "bi-dashboards",
  [PageMap.DATA_OBSERVABILITY_SPEND]: "spend",
  [PageMap.DATA_OBSERVABILITY_LINEAGE_MAP]: "lineage",
  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW]: `data-products/${RouteParams.ModelID}`,
  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_SETTINGS]: `data-products/${RouteParams.ModelID}/settings`,
  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_AUDIT_LOGS]: `data-products/${RouteParams.ModelID}/audit-logs`,
  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_DELETE]: `data-products/${RouteParams.ModelID}/delete`,
  [PageMap.DATA_OBSERVABILITY_DOCUMENTATION]: "documentation",
};

// Metrics product routes
export const MetricsRoutePath: Dictionary<string> = {
  [PageMap.METRICS]: "",
  [PageMap.METRICS_INSIGHTS]: "insights",
  [PageMap.METRICS_PROMQL]: "promql",
  [PageMap.METRIC_VIEW]: "view",
  [PageMap.METRICS_DOCUMENTATION]: "documentation",
  [PageMap.METRICS_SETTINGS_PIPELINE_RULES]: "settings/pipeline-rules",
  [PageMap.METRICS_SETTINGS_RECORDING_RULES]: "settings/recording-rules",
  [PageMap.METRICS_AI_INSIGHTS]: "ai/insights",
  [PageMap.METRICS_AI_INSIGHT_VIEW]: `ai/insights/${RouteParams.ModelID}`,
  [PageMap.METRICS_AI_LOGS]: "ai/logs",
  [PageMap.METRICS_AI_SETTINGS]: "ai/settings",
};

// Traces product routes
export const TracesRoutePath: Dictionary<string> = {
  [PageMap.TRACES]: "",
  [PageMap.TRACES_INSIGHTS]: "insights",
  [PageMap.TRACE_VIEW]: `view/${RouteParams.ModelID}`,
  [PageMap.TRACES_DOCUMENTATION]: "documentation",
  [PageMap.TRACES_SETTINGS_PIPELINES]: "settings/pipelines",
  [PageMap.TRACES_SETTINGS_PIPELINE_VIEW]: `settings/pipelines/${RouteParams.ModelID}`,
  [PageMap.TRACES_SETTINGS_DROP_FILTERS]: "settings/drop-filters",
  [PageMap.TRACES_SETTINGS_DROP_FILTER_VIEW]: `settings/drop-filters/${RouteParams.ModelID}`,
  [PageMap.TRACES_SETTINGS_SCRUB_RULES]: "settings/scrub-rules",
  [PageMap.TRACES_SETTINGS_RECORDING_RULES]: "settings/recording-rules",
  [PageMap.TRACES_AI_INSIGHTS]: "ai/insights",
  [PageMap.TRACES_AI_INSIGHT_VIEW]: `ai/insights/${RouteParams.ModelID}`,
  [PageMap.TRACES_AI_LOGS]: "ai/logs",
  [PageMap.TRACES_AI_SETTINGS]: "ai/settings",
};

// Profiles product routes
export const ProfilesRoutePath: Dictionary<string> = {
  [PageMap.PROFILES]: "",
  [PageMap.PROFILES_INSIGHTS]: "insights",
  [PageMap.PROFILE_VIEW]: `view/${RouteParams.ModelID}`,
  [PageMap.PROFILES_DOCUMENTATION]: "documentation",
  [PageMap.PROFILES_AI_INSIGHTS]: "ai/insights",
  [PageMap.PROFILES_AI_INSIGHT_VIEW]: `ai/insights/${RouteParams.ModelID}`,
  [PageMap.PROFILES_AI_LOGS]: "ai/logs",
  [PageMap.PROFILES_AI_SETTINGS]: "ai/settings",
};

/*
 * Inventory product routes. Detail pages live under `item/` rather than
 * directly beneath the product root so a list page ("overview", "items") can
 * never be shadowed by an id segment.
 */
export const InventoryRoutePath: Dictionary<string> = {
  [PageMap.INVENTORY]: "overview",
  [PageMap.INVENTORY_ITEMS]: "items",
  [PageMap.INVENTORY_DOCUMENTATION]: "documentation",
  [PageMap.INVENTORY_VIEW]: `item/${RouteParams.ModelID}`,
  [PageMap.INVENTORY_VIEW_RELATIONSHIPS]: `item/${RouteParams.ModelID}/relationships`,
  [PageMap.INVENTORY_VIEW_LOGS]: `item/${RouteParams.ModelID}/logs`,
  [PageMap.INVENTORY_VIEW_TRACES]: `item/${RouteParams.ModelID}/traces`,
  [PageMap.INVENTORY_VIEW_METRICS]: `item/${RouteParams.ModelID}/metrics`,
  [PageMap.INVENTORY_VIEW_PROFILES]: `item/${RouteParams.ModelID}/profiles`,
  [PageMap.INVENTORY_VIEW_EXCEPTIONS]: `item/${RouteParams.ModelID}/exceptions`,
  [PageMap.INVENTORY_VIEW_TELEMETRY]: `item/${RouteParams.ModelID}/telemetry`,
  [PageMap.INVENTORY_VIEW_INCIDENTS]: `item/${RouteParams.ModelID}/incidents`,
  [PageMap.INVENTORY_VIEW_ALERTS]: `item/${RouteParams.ModelID}/alerts`,
  [PageMap.INVENTORY_VIEW_SCHEDULED_MAINTENANCE]: `item/${RouteParams.ModelID}/scheduled-maintenance`,
  [PageMap.INVENTORY_VIEW_CUSTOM_FIELDS]: `item/${RouteParams.ModelID}/custom-fields`,
  [PageMap.INVENTORY_VIEW_AUDIT_LOGS]: `item/${RouteParams.ModelID}/audit-logs`,
  [PageMap.INVENTORY_VIEW_SETTINGS]: `item/${RouteParams.ModelID}/settings`,
  [PageMap.INVENTORY_VIEW_DELETE]: `item/${RouteParams.ModelID}/delete`,
  [PageMap.INVENTORY_ARCHIVED]: "archived",
  [PageMap.INVENTORY_MANAGED_DEVICES]: "managed-devices",
  [PageMap.INVENTORY_FLEET]: "fleet",
  [PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS]: `managed-devices/${RouteParams.ModelID}/recommendations`,
  [PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
};

export const TopologyRoutePath: Dictionary<string> = {
  [PageMap.TOPOLOGY]: "overview",
};

export const ExceptionsRoutePath: Dictionary<string> = {
  [PageMap.EXCEPTIONS]: "unresolved",
  [PageMap.EXCEPTIONS_OVERVIEW]: "overview",
  [PageMap.EXCEPTIONS_UNRESOLVED]: "unresolved",
  [PageMap.EXCEPTIONS_RESOLVED]: "resolved",
  [PageMap.EXCEPTIONS_ARCHIVED]: "archived",
  [PageMap.EXCEPTIONS_VIEW_ROOT]: "",
  [PageMap.EXCEPTIONS_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.EXCEPTIONS_VIEW_STACK_TRACE]: `${RouteParams.ModelID}/stack-trace`,
  [PageMap.EXCEPTIONS_VIEW_OCCURRENCES]: `${RouteParams.ModelID}/occurrences`,
  [PageMap.EXCEPTIONS_VIEW_CONTEXT]: `${RouteParams.ModelID}/context`,
  [PageMap.EXCEPTIONS_VIEW_LOGS]: `${RouteParams.ModelID}/logs`,
  [PageMap.EXCEPTIONS_VIEW_AI_ASSISTANCE]: `${RouteParams.ModelID}/ai-assistance`,
  [PageMap.EXCEPTIONS_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.EXCEPTIONS_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.EXCEPTIONS_DOCUMENTATION]: "documentation",
  [PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS]: "settings/source-maps",
  /*
   * The AI section: static paths, so they outrank an exception's own pages
   * (`:id/logs`, `:id/settings`) when a route is matched.
   */
  [PageMap.EXCEPTIONS_AI_INSIGHTS]: "ai/insights",
  [PageMap.EXCEPTIONS_AI_INSIGHT_VIEW]: `ai/insights/${RouteParams.ModelID}`,
  [PageMap.EXCEPTIONS_AI_LOGS]: "ai/logs",
  [PageMap.EXCEPTIONS_AI_SETTINGS]: "ai/settings",
};

export const LlmRoutePath: Dictionary<string> = {
  // The product opens on its conversations.
  [PageMap.LLM]: "conversations",
  [PageMap.LLM_OVERVIEW]: "overview",
  [PageMap.LLM_CONVERSATIONS]: "conversations",
  [PageMap.LLM_CONVERSATION_VIEW]: `conversations/${RouteParams.ModelID}`,
  [PageMap.LLM_ALERTS]: "alerts",
  [PageMap.LLM_USAGE]: "usage",
  [PageMap.LLM_CALLS]: "calls",
  [PageMap.LLM_BUDGETS]: "budgets",
  [PageMap.LLM_PRICING]: "pricing",
  [PageMap.LLM_DOCUMENTATION]: "documentation",
  [PageMap.LLM_CONNECT]: "connect",
};

export const DashboardsRoutePath: Dictionary<string> = {
  [PageMap.DASHBOARDS_ARCHIVED]: "archived",
  [PageMap.DASHBOARD_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.DASHBOARD_VIEW_OVERVIEW]: `${RouteParams.ModelID}/overview`,
  [PageMap.DASHBOARD_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.DASHBOARD_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.DASHBOARD_VIEW_BRANDING]: `${RouteParams.ModelID}/branding`,
  [PageMap.DASHBOARD_VIEW_AUTHENTICATION_SETTINGS]: `${RouteParams.ModelID}/authentication-settings`,
  [PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS]: `${RouteParams.ModelID}/custom-domains`,
  [PageMap.DASHBOARD_VIEW_PRIVATE_USERS]: `${RouteParams.ModelID}/private-users`,
  [PageMap.DASHBOARD_VIEW_SINGLE_SIGN_ON]: `${RouteParams.ModelID}/single-sign-on`,
  [PageMap.DASHBOARD_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.DASHBOARD_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.DASHBOARDS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.DASHBOARDS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.DASHBOARDS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.DASHBOARDS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.DASHBOARDS_SETTINGS_DATA_SOURCES]: "settings/data-sources",
  [PageMap.DASHBOARDS_SETTINGS_DATA_SOURCE_VIEW]: `settings/data-sources/${RouteParams.ModelID}`,
  [PageMap.DASHBOARD_PLAYLISTS]: "playlists",
  [PageMap.DASHBOARD_PLAYLIST_VIEW]: `playlists/${RouteParams.ModelID}`,
  [PageMap.DASHBOARD_PLAYLIST_PLAY]: `playlists/${RouteParams.ModelID}/play`,
};

export const StatusPagesRoutePath: Dictionary<string> = {
  [PageMap.STATUS_PAGES_ARCHIVED]: "archived",
  [PageMap.STATUS_PAGES_GUIDED_SETUP]: "setup",
  [PageMap.STATUS_PAGE_ANNOUNCEMENTS]: "announcements",
  [PageMap.ANNOUNCEMENT_CREATE]: "announcements/create",
  [PageMap.ANNOUNCEMENT_VIEW]: `announcements/${RouteParams.ModelID}`,

  // Status Pages Settings
  [PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES]:
    "settings/announcement-templates",
  [PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES_VIEW]: `settings/announcement-templates/${RouteParams.ModelID}`,
  [PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES]:
    "settings/subscriber-notification-templates",
  [PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES_VIEW]: `settings/subscriber-notification-templates/${RouteParams.ModelID}`,
  [PageMap.STATUS_PAGES_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
  [PageMap.STATUS_PAGES_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.STATUS_PAGES_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.STATUS_PAGES_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.STATUS_PAGES_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.STATUS_PAGES_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.ANNOUNCEMENT_VIEW_NOTIFICATION_LOGS]: `announcements/${RouteParams.ModelID}/notification-logs`,
  [PageMap.ANNOUNCEMENT_VIEW_AUDIT_LOGS]: `announcements/${RouteParams.ModelID}/audit-logs`,
  [PageMap.ANNOUNCEMENT_VIEW_DELETE]: `announcements/${RouteParams.ModelID}/delete`,
  [PageMap.STATUS_PAGE_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.STATUS_PAGE_VIEW_BRANDING]: `${RouteParams.ModelID}/branding`,
  [PageMap.STATUS_PAGE_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.STATUS_PAGE_VIEW_GROUPS]: `${RouteParams.ModelID}/groups`,
  [PageMap.STATUS_PAGE_VIEW_MONITOR_RULES]: `${RouteParams.ModelID}/monitor-rules`,
  [PageMap.STATUS_PAGE_VIEW_MONITOR_RULE_VIEW]: `${RouteParams.ModelID}/monitor-rules/${RouteParams.SubModelID}`,
  [PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULES]: `${RouteParams.ModelID}/monitor-group-rules`,
  [PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULE_VIEW]: `${RouteParams.ModelID}/monitor-group-rules/${RouteParams.SubModelID}`,
  [PageMap.STATUS_PAGE_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.STATUS_PAGE_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.STATUS_PAGE_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.STATUS_PAGE_VIEW_DOMAINS]: `${RouteParams.ModelID}/domains`,
  [PageMap.STATUS_PAGE_VIEW_SUBSCRIBERS]: `${RouteParams.ModelID}/subscribers`,
  [PageMap.STATUS_PAGE_VIEW_PRIVATE_USERS]: `${RouteParams.ModelID}/private-users`,
  [PageMap.STATUS_PAGE_VIEW_ANNOUNCEMENTS]: `${RouteParams.ModelID}/announcements`,
  [PageMap.STATUS_PAGE_VIEW_EMBEDDED]: `${RouteParams.ModelID}/embedded`,
  [PageMap.STATUS_PAGE_VIEW_SUBSCRIBER_SETTINGS]: `${RouteParams.ModelID}/subscriber-settings`,
  [PageMap.STATUS_PAGE_VIEW_SSO]: `${RouteParams.ModelID}/sso`,
  [PageMap.STATUS_PAGE_VIEW_SCIM]: `${RouteParams.ModelID}/scim`,
  [PageMap.STATUS_PAGE_VIEW_CUSTOM_HTML_CSS]: `${RouteParams.ModelID}/custom-code`,
  [PageMap.STATUS_PAGE_VIEW_RESOURCES]: `${RouteParams.ModelID}/resources`,
  [PageMap.STATUS_PAGE_VIEW_REPORTS]: `${RouteParams.ModelID}/reports`,
  [PageMap.STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS]: `${RouteParams.ModelID}/authentication-settings`,
  [PageMap.STATUS_PAGE_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.STATUS_PAGE_VIEW_MCP]: `${RouteParams.ModelID}/mcp`,
  [PageMap.STATUS_PAGE_VIEW_NOTIFICATION_LOGS]: `${RouteParams.ModelID}/notification-logs`,
};

export const IncidentsRoutePath: Dictionary<string> = {
  [PageMap.UNRESOLVED_INCIDENTS]: "unresolved",
  [PageMap.INCIDENT_POSTMORTEMS]: "postmortems",
  [PageMap.INCIDENT_ACTION_ITEMS]: "action-items",
  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK]: "workspace-connection-slack",
  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX]:
    "workspace-connection-matrix",
  [PageMap.INCIDENTS_WORKSPACE_CONNECTIONS]: "workspace-connections",
  [PageMap.INCIDENT_CREATE]: "create",

  // Incident Episodes
  [PageMap.INCIDENT_EPISODES]: "episodes",
  [PageMap.UNRESOLVED_INCIDENT_EPISODES]: "episodes/unresolved",
  [PageMap.INCIDENT_EPISODE_CREATE]: "episodes/create",
  [PageMap.INCIDENT_EPISODE_VIEW]: `episodes/${RouteParams.ModelID}`,
  [PageMap.INCIDENT_EPISODE_VIEW_DELETE]: `episodes/${RouteParams.ModelID}/delete`,
  [PageMap.INCIDENT_EPISODE_VIEW_DESCRIPTION]: `episodes/${RouteParams.ModelID}/description`,
  [PageMap.INCIDENT_EPISODE_VIEW_ROOT_CAUSE]: `episodes/${RouteParams.ModelID}/root-cause`,
  [PageMap.INCIDENT_EPISODE_VIEW_POSTMORTEM]: `episodes/${RouteParams.ModelID}/postmortem`,
  [PageMap.INCIDENT_EPISODE_VIEW_REMEDIATION]: `episodes/${RouteParams.ModelID}/remediation`,
  [PageMap.INCIDENT_EPISODE_VIEW_OWNERS]: `episodes/${RouteParams.ModelID}/owners`,
  [PageMap.INCIDENT_EPISODE_VIEW_STATE_TIMELINE]: `episodes/${RouteParams.ModelID}/state-timeline`,
  [PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS]: `episodes/${RouteParams.ModelID}/incidents`,
  [PageMap.INCIDENT_EPISODE_VIEW_INTERNAL_NOTE]: `episodes/${RouteParams.ModelID}/internal-notes`,
  [PageMap.INCIDENT_EPISODE_VIEW_PUBLIC_NOTE]: `episodes/${RouteParams.ModelID}/public-notes`,
  [PageMap.INCIDENT_EPISODE_VIEW_MEMBERS]: `episodes/${RouteParams.ModelID}/members`,
  [PageMap.INCIDENT_EPISODE_VIEW_SETTINGS]: `episodes/${RouteParams.ModelID}/settings`,
  [PageMap.INCIDENT_EPISODE_VIEW_AUDIT_LOGS]: `episodes/${RouteParams.ModelID}/audit-logs`,

  // Incident Settings
  [PageMap.INCIDENTS_SETTINGS_ALL_RULES]: "settings/all-rules",
  [PageMap.INCIDENTS_SETTINGS_LIFECYCLE]: "settings/lifecycle",
  [PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES]:
    "settings/templates-and-notes",
  [PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW]:
    "settings/fields-and-workflow",
  [PageMap.INCIDENTS_SETTINGS_STATE]: "settings/state",
  [PageMap.INCIDENTS_SETTINGS_SEVERITY]: "settings/severity",
  [PageMap.INCIDENTS_SETTINGS_TEMPLATES]: "settings/templates",
  [PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW]: `settings/templates/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES]: "settings/note-templates",
  [PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW]: `settings/note-templates/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES]:
    "settings/postmortem-templates",
  [PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW]: `settings/postmortem-templates/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES]:
    "settings/postmortem-statuses",
  [PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
  [PageMap.INCIDENTS_SETTINGS_GROUPING_RULES]: "settings/grouping-rules",
  [PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES]: "settings/on-call-rules",
  [PageMap.INCIDENTS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW]: `settings/owner-rules/episodes/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES]: "settings/privacy-rules",
  [PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW]: `settings/privacy-rules/episodes/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_PRIVACY_RULE_VIEW]: `settings/privacy-rules/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW]: `settings/label-rules/episodes/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES]: "settings/runbook-rules",
  [PageMap.INCIDENTS_SETTINGS_SLA_RULES]: "settings/sla-rules",
  [PageMap.INCIDENTS_SETTINGS_REMINDER_RULES]: "settings/reminder-rules",
  [PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.INCIDENTS_SETTINGS_ROLES]: "settings/roles",
  [PageMap.INCIDENTS_SETTINGS_MEASUREMENTS]: "settings/measurements",
  [PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS]: "settings/linked-alerts",
  [PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL]:
    "settings/public-note-approval",
  [PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS]:
    "settings/subscriber-notifications",
  [PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP]:
    "settings/episode-membership",
  [PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY]: "settings/on-call-policy",
  [PageMap.INCIDENTS_SETTINGS_NUMBERING]: "settings/numbering",
  [PageMap.INCIDENTS_SETTINGS_RETENTION]: "settings/data-retention",

  /*
   * The AI section. Settings and Auto Remediation Rules were at settings/ai
   * and settings/auto-remediation-rules, which forward here
   * (MOVED_AI_SECTION_PATHS).
   */
  [PageMap.INCIDENTS_AI_INSIGHTS]: "ai/insights",
  [PageMap.INCIDENTS_AI_LOGS]: "ai/logs",
  [PageMap.INCIDENTS_SETTINGS_AI]: "ai/settings",

  [PageMap.INCIDENT_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.INCIDENT_VIEW_STATE_TIMELINE]: `${RouteParams.ModelID}/state-timeline`,
  [PageMap.INCIDENT_VIEW_REMEDIATION]: `${RouteParams.ModelID}/remediation`,
  [PageMap.INCIDENT_VIEW_ROOT_CAUSE]: `${RouteParams.ModelID}/root-cause`,
  [PageMap.INCIDENT_VIEW_POSTMORTEM]: `${RouteParams.ModelID}/postmortem`,
  [PageMap.INCIDENT_VIEW_DESCRIPTION]: `${RouteParams.ModelID}/description`,
  [PageMap.INCIDENT_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.INCIDENT_VIEW_ROLES]: `${RouteParams.ModelID}/roles`,
  [PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS]: `${RouteParams.ModelID}/on-call-policy-execution-logs`,
  [PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS]: `${RouteParams.ModelID}/notification-logs`,
  [PageMap.INCIDENT_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai-logs`,
  [PageMap.INCIDENT_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.INCIDENT_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.INCIDENT_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.INCIDENT_VIEW_INTERNAL_NOTE]: `${RouteParams.ModelID}/internal-notes`,
  [PageMap.INCIDENT_VIEW_PUBLIC_NOTE]: `${RouteParams.ModelID}/public-notes`,
  [PageMap.INCIDENT_VIEW_SLA]: `${RouteParams.ModelID}/sla`,
  [PageMap.INCIDENT_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.INCIDENT_VIEW_RUNBOOKS]: `${RouteParams.ModelID}/runbooks`,
  [PageMap.INCIDENT_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
};

export const AlertsRoutePath: Dictionary<string> = {
  [PageMap.ALERT_CREATE]: "create",
  [PageMap.UNRESOLVED_ALERTS]: "unresolved",
  [PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK]: "workspace-connection-slack",
  [PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX]: "workspace-connection-matrix",
  [PageMap.ALERTS_WORKSPACE_CONNECTIONS]: "workspace-connections",

  // Alert Episodes
  [PageMap.ALERT_EPISODES]: "episodes",
  [PageMap.UNRESOLVED_ALERT_EPISODES]: "episodes/unresolved",
  [PageMap.ALERT_EPISODE_CREATE]: "episodes/create",
  [PageMap.ALERT_EPISODE_VIEW]: `episodes/${RouteParams.ModelID}`,
  [PageMap.ALERT_EPISODE_VIEW_DELETE]: `episodes/${RouteParams.ModelID}/delete`,
  [PageMap.ALERT_EPISODE_VIEW_DESCRIPTION]: `episodes/${RouteParams.ModelID}/description`,
  [PageMap.ALERT_EPISODE_VIEW_ROOT_CAUSE]: `episodes/${RouteParams.ModelID}/root-cause`,
  [PageMap.ALERT_EPISODE_VIEW_OWNERS]: `episodes/${RouteParams.ModelID}/owners`,
  [PageMap.ALERT_EPISODE_VIEW_STATE_TIMELINE]: `episodes/${RouteParams.ModelID}/state-timeline`,
  [PageMap.ALERT_EPISODE_VIEW_ALERTS]: `episodes/${RouteParams.ModelID}/alerts`,
  [PageMap.ALERT_EPISODE_VIEW_INTERNAL_NOTE]: `episodes/${RouteParams.ModelID}/internal-notes`,
  [PageMap.ALERT_EPISODE_VIEW_REMEDIATION]: `episodes/${RouteParams.ModelID}/remediation`,

  // Alert Settings
  [PageMap.ALERTS_SETTINGS_ALL_RULES]: "settings/all-rules",
  [PageMap.ALERTS_SETTINGS_LIFECYCLE]: "settings/lifecycle",
  [PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS]:
    "settings/templates-and-fields",
  [PageMap.ALERTS_SETTINGS_STATE]: "settings/state",
  [PageMap.ALERTS_SETTINGS_SEVERITY]: "settings/severity",
  [PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES]: "settings/note-templates",
  [PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW]: `settings/note-templates/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
  [PageMap.ALERTS_SETTINGS_GROUPING_RULES]: "settings/grouping-rules",
  [PageMap.ALERTS_SETTINGS_ON_CALL_RULES]: "settings/on-call-rules",
  [PageMap.ALERTS_SETTINGS_INCIDENT_RULES]: "settings/incident-rules",
  [PageMap.ALERTS_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW]: `settings/owner-rules/episodes/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_PRIVACY_RULES]: "settings/privacy-rules",
  [PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW]: `settings/privacy-rules/episodes/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_PRIVACY_RULE_VIEW]: `settings/privacy-rules/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW]: `settings/label-rules/episodes/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.ALERTS_SETTINGS_RUNBOOK_RULES]: "settings/runbook-rules",
  [PageMap.ALERTS_SETTINGS_REMINDER_RULES]: "settings/reminder-rules",
  [PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS]: "settings/rules-audit-logs",
  [PageMap.ALERTS_SETTINGS_MEASUREMENTS]: "settings/measurements",
  [PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP]: "settings/episode-membership",
  [PageMap.ALERTS_SETTINGS_NUMBERING]: "settings/numbering",
  [PageMap.ALERTS_SETTINGS_RETENTION]: "settings/data-retention",

  /*
   * The AI section. Settings and Auto Remediation Rules were at settings/ai
   * and settings/auto-remediation-rules, which forward here
   * (MOVED_AI_SECTION_PATHS).
   */
  [PageMap.ALERTS_AI_INSIGHTS]: "ai/insights",
  [PageMap.ALERTS_AI_LOGS]: "ai/logs",
  [PageMap.ALERTS_SETTINGS_AI]: "ai/settings",

  [PageMap.ALERT_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.ALERT_VIEW_STATE_TIMELINE]: `${RouteParams.ModelID}/state-timeline`,
  [PageMap.ALERT_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS]: `${RouteParams.ModelID}/on-call-policy-execution-logs`,
  [PageMap.ALERT_VIEW_NOTIFICATION_LOGS]: `${RouteParams.ModelID}/notification-logs`,
  [PageMap.ALERT_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai-logs`,
  [PageMap.ALERT_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.ALERT_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.ALERT_VIEW_DESCRIPTION]: `${RouteParams.ModelID}/description`,
  [PageMap.ALERT_VIEW_ROOT_CAUSE]: `${RouteParams.ModelID}/root-cause`,
  [PageMap.ALERT_VIEW_REMEDIATION]: `${RouteParams.ModelID}/remediation`,
  [PageMap.ALERT_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.ALERT_VIEW_INTERNAL_NOTE]: `${RouteParams.ModelID}/internal-notes`,
  [PageMap.ALERT_VIEW_RUNBOOKS]: `${RouteParams.ModelID}/runbooks`,
  [PageMap.ALERT_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.ALERT_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.ALERT_EPISODE_VIEW_AUDIT_LOGS]: `episodes/${RouteParams.ModelID}/audit-logs`,
};

export const ScheduledMaintenanceEventsRoutePath: Dictionary<string> = {
  [PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS]: "ongoing",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_CALENDAR]: "calendar",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK]:
    "workspace-connection-slack",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX]:
    "workspace-connection-matrix",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTIONS]:
    "workspace-connections",
  [PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE]: "create",

  // Scheduled Maintenance Settings
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_STATE]: "settings/state",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES]:
    "settings/templates",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES_VIEW]: `settings/templates/${RouteParams.ModelID}`,
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES]:
    "settings/note-templates",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES_VIEW]: `settings/note-templates/${RouteParams.ModelID}`,
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CUSTOM_FIELDS]:
    "settings/custom-fields",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULES]:
    "settings/owner-rules",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULES]:
    "settings/label-rules",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RUNBOOK_RULES]:
    "settings/runbook-rules",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_REMINDER_RULES]:
    "settings/reminder-rules",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RULES_AUDIT_LOGS]:
    "settings/rules-audit-logs",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_MEASUREMENTS]:
    "settings/measurements",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING]:
    "settings/numbering",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CALENDAR]: "settings/calendar",
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_PUBLIC_NOTE_APPROVAL]:
    "settings/public-note-approval",

  [PageMap.SCHEDULED_MAINTENANCE_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_STATE_TIMELINE]: `${RouteParams.ModelID}/state-timeline`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_DESCRIPTION]: `${RouteParams.ModelID}/description`,
  [PageMap.SCHEDULED_MAINTENANCE_INTERNAL_NOTE]: `${RouteParams.ModelID}/internal-notes`,
  [PageMap.SCHEDULED_MAINTENANCE_PUBLIC_NOTE]: `${RouteParams.ModelID}/public-notes`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_SETTINGS]: `${RouteParams.ModelID}/settings`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_NOTIFICATION_LOGS]: `${RouteParams.ModelID}/notification-logs`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_AI_LOGS]: `${RouteParams.ModelID}/ai-logs`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_RUNBOOKS]: `${RouteParams.ModelID}/runbooks`,
  [PageMap.SCHEDULED_MAINTENANCE_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
};

export const SettingsRoutePath: Dictionary<string> = {
  [PageMap.SETTINGS_DANGERZONE]: "danger-zone",
  [PageMap.SETTINGS_AUDIT_LOGS]: "audit-logs",
  [PageMap.SETTINGS_AUDIT_LOGS_SETTINGS]: "audit-logs/settings",
  [PageMap.SETTINGS_AUDIT_LOGS_EXPORT]: "audit-logs/export",
  [PageMap.SETTINGS_NOTIFICATION_SETTINGS]: "notification-settings",
  [PageMap.SETTINGS_NOTIFICATION_LOGS]: "notification-logs",
  [PageMap.SETTINGS_MOBILE_APPS]: "mobile-apps",
  [PageMap.SETTINGS_AI_FEATURES]: "ai-features",
  [PageMap.SETTINGS_AI_LLM_PROVIDERS]: "llm-providers",
  [PageMap.SETTINGS_AI_LLM_PROVIDER_VIEW]: `llm-providers/${RouteParams.ModelID}`,
  [PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS]: "external-mcp-servers",
  [PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVER_VIEW]: `external-mcp-servers/${RouteParams.ModelID}`,
  [PageMap.SETTINGS_AI_CREDITS]: "ai-credits",
  [PageMap.SETTINGS_AI_RESULTS]: "ai-results",
  [PageMap.SETTINGS_AI_LOGS]: "ai-logs",
  [PageMap.SETTINGS_MCP_SERVER]: "mcp-server",
  [PageMap.SETTINGS_APIKEYS]: `api-keys`,
  [PageMap.SETTINGS_APIKEY_VIEW]: `api-keys/${RouteParams.ModelID}`,
  [PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS]: `telemetry-ingestion-keys`,
  [PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW]: `telemetry-ingestion-keys/${RouteParams.ModelID}`,
  [PageMap.SETTINGS_TELEMETRY_SETTINGS]: `telemetry-settings`,
  [PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES]: `telemetry-privacy-rules`,
  [PageMap.SETTINGS_SLACK_INTEGRATION]: "slack-integration",
  [PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION]: "microsoft-teams-integration",
  [PageMap.SETTINGS_MATTERMOST_INTEGRATION]: "mattermost-integration",
  [PageMap.SETTINGS_MATRIX_INTEGRATION]: "matrix-integration",
  [PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES]:
    "workspace-notification-rules",
  [PageMap.SETTINGS_VIDEO_CALLS]: "video-calls",

  [PageMap.SETTINGS_DOMAINS]: "domains",
  [PageMap.SETTINGS_SSO]: "sso",
  [PageMap.SETTINGS_SCIM]: "scim",
  [PageMap.SETTINGS_BILLING]: "billing",
  [PageMap.SETTINGS_BILLING_INVOICES]: "invoices",
  [PageMap.SETTINGS_USAGE_HISTORY]: "usage-history",
  [PageMap.SETTINGS_LABELS]: "labels",
  [PageMap.SETTINGS_PRODUCTS]: "products",
  [PageMap.SETTINGS_CONNECT]: "connect",
  [PageMap.SETTINGS_MEMBER_ONBOARDING]: "member-onboarding",
  [PageMap.SETTINGS_IMPORT_FROM_TOOL]: "import",
};

export const UsersRoutePath: Dictionary<string> = {
  [PageMap.USER_CUSTOM_FIELDS]: "custom-fields",

  [PageMap.USER_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.USER_VIEW_TEAMS]: `${RouteParams.ModelID}/teams`,
  [PageMap.USER_VIEW_EFFECTIVE_PERMISSIONS]: `${RouteParams.ModelID}/effective-permissions`,
  [PageMap.USER_VIEW_NOTIFICATION_RULES]: `${RouteParams.ModelID}/notification-rules`,
  [PageMap.USER_VIEW_ON_CALL_READINESS]: `${RouteParams.ModelID}/on-call-readiness`,
  [PageMap.USER_VIEW_NOTIFICATION_METHODS]: `${RouteParams.ModelID}/notification-methods`,
  [PageMap.USER_VIEW_ON_CALL_RULES]: `${RouteParams.ModelID}/${ON_CALL_RULES_PAGE_PATH}`,
  [PageMap.USER_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.USER_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
};

export const TeamsRoutePath: Dictionary<string> = {
  [PageMap.TEAM_CUSTOM_FIELDS]: "custom-fields",
  [PageMap.TEAM_ROLES]: "roles",
  [PageMap.TEAM_ROLE_VIEW]: `roles/${RouteParams.ModelID}`,
  [PageMap.TEAM_ROLE_VIEW_AUDIT_LOGS]: `roles/${RouteParams.ModelID}/audit-logs`,

  [PageMap.TEAM_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.TEAM_VIEW_MEMBERS]: `${RouteParams.ModelID}/members`,
  [PageMap.TEAM_VIEW_PERMISSIONS]: `${RouteParams.ModelID}/permissions`,
  [PageMap.TEAM_VIEW_EFFECTIVE_PERMISSIONS]: `${RouteParams.ModelID}/effective-permissions`,
  [PageMap.TEAM_VIEW_COMPLIANCE]: `${RouteParams.ModelID}/compliance`,
  [PageMap.TEAM_VIEW_ON_CALL_SCHEDULES]: `${RouteParams.ModelID}/on-call-schedules`,
  [PageMap.TEAM_VIEW_CUSTOM_FIELDS]: `${RouteParams.ModelID}/custom-fields`,
  [PageMap.TEAM_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
  [PageMap.TEAM_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
};

export const OnCallDutyRoutePath: Dictionary<string> = {
  [PageMap.ON_CALL_DUTY_SCHEDULES]: "schedules",

  // On-Call Duty Settings
  [PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS]: "settings/custom-fields",
  [PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES]: "settings/label-rules",
  [PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_LABEL_RULE_VIEW]: `settings/label-rules/incoming-call-policies/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_LABEL_RULE_VIEW]: `settings/label-rules/schedules/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULE_VIEW]: `settings/label-rules/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES]: "settings/owner-rules",
  [PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_OWNER_RULE_VIEW]: `settings/owner-rules/incoming-call-policies/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_OWNER_RULE_VIEW]: `settings/owner-rules/schedules/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULE_VIEW]: `settings/owner-rules/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS]:
    "settings/sms-and-call-limits",
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW]: `schedules/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_DELETE]: `schedules/${RouteParams.ModelID}/delete`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS]: `schedules/${RouteParams.ModelID}/layers`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OVERRIDES]: `schedules/${RouteParams.ModelID}/overrides`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_NOTIFICATION_LOGS]: `schedules/${RouteParams.ModelID}/notification-logs`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OWNERS]: `schedules/${RouteParams.ModelID}/owners`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_AUDIT_LOGS]: `schedules/${RouteParams.ModelID}/audit-logs`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_SETTINGS]: `schedules/${RouteParams.ModelID}/settings`,
  [PageMap.ON_CALL_DUTY_POLICIES]: "policies",
  [PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED]: "policies/archived",
  [PageMap.ON_CALL_DUTY_READINESS]: "readiness",
  [PageMap.ON_CALL_DUTY_GUIDED_SETUP]: "setup",
  [PageMap.ON_CALL_DUTY_CALENDAR_FEEDS]: "calendar-feeds",
  [PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS]: "holiday-calendars",
  [PageMap.ON_CALL_DUTY_HOLIDAY_CALENDAR_VIEW]: `holiday-calendars/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE]: "schedule-timeline",
  [PageMap.ON_CALL_DUTY_POLICY_VIEW]: `policies/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_DELETE]: `policies/${RouteParams.ModelID}/delete`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_SETTINGS]: `policies/${RouteParams.ModelID}/settings`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOGS]: `policies/${RouteParams.ModelID}/execution-logs`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_CUSTOM_FIELDS]: `policies/${RouteParams.ModelID}/custom-fields`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOG_VIEW]: `policies/${RouteParams.ModelID}/execution-logs/${RouteParams.SubModelID}`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_NOTIFICATION_LOGS]: `policies/${RouteParams.ModelID}/notification-logs`,
  //owners
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_OWNERS]: `policies/${RouteParams.ModelID}/owners`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_AUDIT_LOGS]: `policies/${RouteParams.ModelID}/audit-logs`,
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION]: `policies/${RouteParams.ModelID}/escalation`,
  [PageMap.ON_CALL_DUTY_EXECUTION_LOGS]: "execution-logs",
  [PageMap.ON_CALLDUTY_USER_TIME_LOGS]: "user-time-logs",
  [PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES]: "user-overrides",
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_USER_OVERRIDES]: `policies/${RouteParams.ModelID}/user-overrides`,
  [PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE]: `execution-logs/${RouteParams.ModelID}`,
  //slack
  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK]:
    "workspace-connection-slack",
  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    "workspace-connection-microsoft-teams",
  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST]:
    "workspace-connection-mattermost",
  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX]:
    "workspace-connection-matrix",
  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTIONS]: "workspace-connections",

  // Incoming Call Policy
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES]: "incoming-call-policies",
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW]: `incoming-call-policies/${RouteParams.ModelID}`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_ESCALATION]: `incoming-call-policies/${RouteParams.ModelID}/escalation`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOGS]: `incoming-call-policies/${RouteParams.ModelID}/logs`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOG_VIEW]: `incoming-call-policies/${RouteParams.ModelID}/logs/${RouteParams.SubModelID}`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_OWNERS]: `incoming-call-policies/${RouteParams.ModelID}/owners`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_AUDIT_LOGS]: `incoming-call-policies/${RouteParams.ModelID}/audit-logs`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_SETTINGS]: `incoming-call-policies/${RouteParams.ModelID}/settings`,
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_DELETE]: `incoming-call-policies/${RouteParams.ModelID}/delete`,
};

export const MonitorGroupRoutePath: Dictionary<string> = {
  [PageMap.MONITOR_GROUP_VIEW]: `${RouteParams.ModelID}`,
  [PageMap.MONITOR_GROUP_VIEW_OWNERS]: `${RouteParams.ModelID}/owners`,
  [PageMap.MONITOR_GROUP_VIEW_INCIDENTS]: `${RouteParams.ModelID}/incidents`,
  [PageMap.MONITOR_GROUP_VIEW_ALERTS]: `${RouteParams.ModelID}/alerts`,
  [PageMap.MONITOR_GROUP_VIEW_DELETE]: `${RouteParams.ModelID}/delete`,
  [PageMap.MONITOR_GROUP_VIEW_MONITORS]: `${RouteParams.ModelID}/monitors`,
  [PageMap.MONITOR_GROUP_VIEW_AUDIT_LOGS]: `${RouteParams.ModelID}/audit-logs`,
};

export const UserSettingsRoutePath: Dictionary<string> = {
  /*
   * User Settings' own address: it opens the setup checklist while essential
   * steps are left on it, and Notification Methods - where User Settings
   * always opened - after (#7039, Pages/UserSettings/Landing). The nav bar's
   * User Settings, Search's User Settings and every page's "User Settings"
   * crumb go here.
   */
  [PageMap.USER_SETTINGS]: "",
  [PageMap.USER_SETTINGS_CUSTOM_FIELDS]: "custom-fields",
  [PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS]: "notification-settings",
  [PageMap.USER_SETTINGS_NOTIFICATION_METHODS]: "notification-methods",
  [PageMap.USER_SETTINGS_ON_CALL_RULES]: ON_CALL_RULES_PAGE_PATH,
  [PageMap.USER_SETTINGS_SLACK_INTEGRATION]: "slack-integration",
  [PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION]:
    "microsoft-teams-integration",
  [PageMap.USER_SETTINGS_MATTERMOST_INTEGRATION]: "mattermost-integration",
  [PageMap.USER_SETTINGS_MATRIX_INTEGRATION]: "matrix-integration",
  [PageMap.USER_SETTINGS_ON_CALL_LOGS]: "on-call-logs",
  [PageMap.USER_SETTINGS_ON_CALL_LOGS_TIMELINE]: `on-call-logs/${RouteParams.ModelID}`,
  [PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS]:
    "incoming-call-phone-numbers",
  [PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED]: "calendar-feed",
  [PageMap.USER_SETTINGS_EMAIL_PREFERENCES]: "email-preferences",
  [PageMap.USER_SETTINGS_SETUP]: "setup",
  [PageMap.USER_SETTINGS_ONBOARDING]: "onboarding",
};

/*
 * The pages under Home (…/home/): Home itself is one page, and Setup health
 * is about the whole project, so it lives beside it rather than in a
 * product (#6812).
 */
export const HomeRoutePath: Dictionary<string> = {
  [PageMap.HOME_SETUP_HEALTH]: "setup-health",
  [PageMap.HOME_CONNECT]: "connect",
  [PageMap.INFRASTRUCTURE_GUIDED_SETUP]: "infrastructure/setup",
};

const RouteMap: Dictionary<Route> = {
  [PageMap.INIT]: new Route(`/dashboard`),

  [PageMap.WELCOME]: new Route(`/dashboard/welcome`),

  [PageMap.PROJECT_SSO]: new Route(`/dashboard/${RouteParams.ProjectID}/sso`),

  [PageMap.INIT_PROJECT]: new Route(`/dashboard/${RouteParams.ProjectID}`),

  [PageMap.HOME]: new Route(`/dashboard/${RouteParams.ProjectID}/home/`),

  [PageMap.HOME_SETUP_HEALTH]: new Route(
    `/dashboard/${RouteParams.ProjectID}/home/${
      HomeRoutePath[PageMap.HOME_SETUP_HEALTH]
    }`,
  ),

  [PageMap.HOME_CONNECT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/${HomeRoutePath[PageMap.HOME_CONNECT]}`,
  ),

  [PageMap.INFRASTRUCTURE_GUIDED_SETUP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/${
      HomeRoutePath[PageMap.INFRASTRUCTURE_GUIDED_SETUP]
    }`,
  ),

  /*
   * Everything under …/home/ but Home itself: the addresses of the lists
   * Home used to hold, which forward to the products' own lists
   * (MOVED_HOME_LIST_PATHS). Home (…/home/) outranks it in the router, so
   * it only ever gets the addresses under Home.
   */
  [PageMap.MOVED_HOME_LISTS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/home/*`,
  ),

  [PageMap.MONITORS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/*`,
  ),
  [PageMap.MONITORS]: new Route(`/dashboard/${RouteParams.ProjectID}/monitors`),

  [PageMap.MONITORS_INOPERATIONAL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_INOPERATIONAL]
    }`,
  ),

  [PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK]
    }`,
  ),

  [PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]
    }`,
  ),

  [PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST]
    }`,
  ),

  [PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX]
    }`,
  ),

  [PageMap.MONITORS_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_WORKSPACE_CONNECTIONS]
    }`,
  ),

  [PageMap.MONITOR_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_CREATE]
    }`,
  ),

  [PageMap.MONITOR_GUIDED_SETUP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_GUIDED_SETUP]
    }`,
  ),

  [PageMap.MONITORS_DISABLED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_DISABLED]
    }`,
  ),

  [PageMap.MONITORS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_ARCHIVED]
    }`,
  ),

  [PageMap.MONITORS_PROBE_DISABLED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_PROBE_DISABLED]
    }`,
  ),

  [PageMap.MONITORS_PROBE_DISCONNECTED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_PROBE_DISCONNECTED]
    }`,
  ),

  [PageMap.MONITOR_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW]
    }`,
  ),

  [PageMap.MONITOR_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.MONITOR_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_OWNERS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_STATUS_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_STATUS_TIMELINE]
    }`,
  ),

  [PageMap.MONITOR_VIEW_SLOS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_SLOS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_DELETE]
    }`,
  ),

  [PageMap.MONITOR_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_ALERTS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_PROBES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_PROBES]
    }`,
  ),

  [PageMap.MONITOR_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_LOGS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_CRITERIA]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_CRITERIA]
    }`,
  ),

  [PageMap.MONITOR_VIEW_DEPENDENCIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_DEPENDENCIES]
    }`,
  ),

  [PageMap.MONITOR_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_METRICS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.MONITOR_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITOR_VIEW_AUDIT_LOGS]
    }`,
  ),

  // Monitor Settings Routes
  [PageMap.MONITORS_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_SECRETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_SECRETS]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_TEMPLATES]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_PROBES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_PROBES]
    }`,
  ),

  [PageMap.MONITORS_SETTINGS_PROBE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitors/${
      MonitorsRoutePath[PageMap.MONITORS_SETTINGS_PROBE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/*`,
  ),

  [PageMap.ALERTS]: new Route(`/dashboard/${RouteParams.ProjectID}/alerts`),

  [PageMap.UNRESOLVED_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.UNRESOLVED_ALERTS]
    }`,
  ),

  [PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK]
    }`,
  ),

  [PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]
    }`,
  ),

  [PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST]
    }`,
  ),

  [PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX]
    }`,
  ),

  [PageMap.ALERTS_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTIONS]
    }`,
  ),

  [PageMap.ALERT_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_CREATE]
    }`,
  ),

  [PageMap.ALERT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW]
    }`,
  ),

  [PageMap.ALERT_VIEW_STATE_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_STATE_TIMELINE]
    }`,
  ),

  [PageMap.ALERT_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_OWNERS]
    }`,
  ),

  [PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS]
    }`,
  ),

  [PageMap.ALERT_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.ALERT_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.ALERT_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_DELETE]
    }`,
  ),

  [PageMap.ALERT_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.ALERT_VIEW_DESCRIPTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_DESCRIPTION]
    }`,
  ),

  [PageMap.ALERT_VIEW_ROOT_CAUSE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_ROOT_CAUSE]
    }`,
  ),

  [PageMap.ALERT_VIEW_REMEDIATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_REMEDIATION]
    }`,
  ),

  [PageMap.ALERT_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.ALERT_VIEW_INTERNAL_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_INTERNAL_NOTE]
    }`,
  ),

  [PageMap.ALERT_VIEW_RUNBOOKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_RUNBOOKS]
    }`,
  ),

  [PageMap.ALERT_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_INCIDENTS]
    }`,
  ),

  // Alert Settings Routes
  [PageMap.ALERTS_SETTINGS_ALL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_ALL_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_LIFECYCLE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_LIFECYCLE]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_STATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_STATE]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_SEVERITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_SEVERITY]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_GROUPING_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_GROUPING_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_ON_CALL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_ON_CALL_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_INCIDENT_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_INCIDENT_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_RUNBOOK_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_RUNBOOK_RULES]
    }`,
  ),

  /*
   * The AI section's pages, Insights first: the "AI" crumb of the section's
   * other pages links to the first page declared under …/alerts/ai.
   */
  [PageMap.ALERTS_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_AI_INSIGHTS]
    }`,
  ),

  [PageMap.ALERTS_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_AI_LOGS]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_REMINDER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_REMINDER_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_PRIVACY_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_PRIVACY_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_PRIVACY_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_PRIVACY_RULE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_MEASUREMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_MEASUREMENTS]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_NUMBERING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_NUMBERING]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_RETENTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_RETENTION]
    }`,
  ),

  [PageMap.ALERTS_SETTINGS_AI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERTS_SETTINGS_AI]
    }`,
  ),

  // Alert Episodes
  [PageMap.ALERT_EPISODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODES]
    }`,
  ),

  [PageMap.UNRESOLVED_ALERT_EPISODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.UNRESOLVED_ALERT_EPISODES]
    }`,
  ),

  [PageMap.ALERT_EPISODE_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_CREATE]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_DELETE]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_DESCRIPTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_DESCRIPTION]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_ROOT_CAUSE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_ROOT_CAUSE]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_STATE_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_STATE_TIMELINE]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_ALERTS]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_INTERNAL_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_INTERNAL_NOTE]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_REMEDIATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_REMEDIATION]
    }`,
  ),

  [PageMap.ALERT_EPISODE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.ALERT_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/alerts/${
      AlertsRoutePath[PageMap.ALERT_VIEW_AUDIT_LOGS]
    }`,
  ),

  // Incidents

  [PageMap.INCIDENTS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/*`,
  ),

  [PageMap.INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents`,
  ),

  [PageMap.UNRESOLVED_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.UNRESOLVED_INCIDENTS]
    }`,
  ),

  [PageMap.INCIDENT_POSTMORTEMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_POSTMORTEMS]
    }`,
  ),

  [PageMap.INCIDENT_ACTION_ITEMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_ACTION_ITEMS]
    }`,
  ),

  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK]
    }`,
  ),

  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]
    }`,
  ),

  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST]
    }`,
  ),

  [PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX]
    }`,
  ),

  [PageMap.INCIDENTS_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTIONS]
    }`,
  ),

  [PageMap.INCIDENT_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_CREATE]
    }`,
  ),

  // Incident Episodes
  [PageMap.INCIDENT_EPISODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODES]
    }`,
  ),

  [PageMap.UNRESOLVED_INCIDENT_EPISODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.UNRESOLVED_INCIDENT_EPISODES]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_CREATE]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_DELETE]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_DESCRIPTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_DESCRIPTION]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_ROOT_CAUSE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_ROOT_CAUSE]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_POSTMORTEM]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_POSTMORTEM]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_REMEDIATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_REMEDIATION]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_STATE_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_STATE_TIMELINE]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.INCIDENT_EPISODE_VIEW_INTERNAL_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_INTERNAL_NOTE]
    }`,
  ),
  [PageMap.INCIDENT_EPISODE_VIEW_PUBLIC_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_PUBLIC_NOTE]
    }`,
  ),
  [PageMap.INCIDENT_EPISODE_VIEW_MEMBERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_MEMBERS]
    }`,
  ),
  [PageMap.INCIDENT_EPISODE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_SETTINGS]
    }`,
  ),
  [PageMap.INCIDENT_EPISODE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.USER_PROFILE_OVERVIEW]: new Route(
    `/dashboard/user-profile/overview`,
  ),
  [PageMap.USER_PROFILE_PASSWORD]: new Route(
    `/dashboard/user-profile/password-management`,
  ),
  [PageMap.USER_PASSKEYS]: new Route(`/dashboard/user-profile/passkeys`),
  [PageMap.USER_TWO_FACTOR_AUTH]: new Route(
    `/dashboard/user-profile/two-factor-auth`,
  ),
  [PageMap.USER_ACTIVE_SESSIONS]: new Route(
    `/dashboard/user-profile/active-sessions`,
  ),
  [PageMap.USER_PROFILE_PICTURE]: new Route(
    `/dashboard/user-profile/profile-picture`,
  ),
  [PageMap.USER_PROFILE_DELETE]: new Route(
    `/dashboard/user-profile/delete-account`,
  ),

  [PageMap.ACTIVE_INCIDENTS]: new Route(`/dashboard/active-incidents`),

  [PageMap.ACTIVE_ALERTS]: new Route(`/dashboard/active-alerts`),

  [PageMap.ACTIVE_ALERT_EPISODES]: new Route(
    `/dashboard/active-alert-episodes`,
  ),

  [PageMap.ACTIVE_INCIDENT_EPISODES]: new Route(
    `/dashboard/active-incident-episodes`,
  ),

  [PageMap.PROJECT_INVITATIONS]: new Route(`/dashboard/project-invitations`),

  [PageMap.MY_ON_CALL_POLICIES]: new Route(`/dashboard/my-on-call-policies`),

  // Common/Types/Workspace/ConnectCallback's CONNECT_RETURN_PATH, under /dashboard.
  [PageMap.CONNECT_RETURN]: new Route(`/dashboard/connect-return`),

  /*
   * Common/Types/StatusPage/StatusPageResourcesLink's
   * STATUS_PAGE_RESOURCES_BY_ID_PATH, under /dashboard: where the status
   * page's preview sends its owner to add resources (#9180).
   */
  [PageMap.STATUS_PAGE_RESOURCES_BY_ID]: new Route(
    `/dashboard/status-pages/${RouteParams.ModelID}/resources`,
  ),

  [PageMap.INCIDENT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_STATE_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_STATE_TIMELINE]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_REMEDIATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_REMEDIATION]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_ROOT_CAUSE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_ROOT_CAUSE]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_POSTMORTEM]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_POSTMORTEM]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_DESCRIPTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_DESCRIPTION]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_OWNERS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_ROLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_ROLES]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_DELETE]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_INTERNAL_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_INTERNAL_NOTE]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_PUBLIC_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_PUBLIC_NOTE]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_SLA]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_SLA]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_RUNBOOKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_RUNBOOKS]
    }`,
  ),

  [PageMap.INCIDENT_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENT_VIEW_ALERTS]
    }`,
  ),

  // Incident Settings Routes
  [PageMap.INCIDENTS_SETTINGS_ALL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ALL_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_LIFECYCLE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LIFECYCLE]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_STATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_STATE]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_SEVERITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_SEVERITY]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_TEMPLATES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_GROUPING_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_GROUPING_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES]
    }`,
  ),

  /*
   * The AI section's pages, Insights first: the "AI" crumb of the section's
   * other pages links to the first page declared under …/incidents/ai.
   */
  [PageMap.INCIDENTS_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_AI_INSIGHTS]
    }`,
  ),

  [PageMap.INCIDENTS_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_AI_LOGS]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_PRIVACY_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULE_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_SLA_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_SLA_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_REMINDER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_REMINDER_RULES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_ROLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ROLES]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_MEASUREMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_MEASUREMENTS]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_NUMBERING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_NUMBERING]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_RETENTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_RETENTION]
    }`,
  ),

  [PageMap.INCIDENTS_SETTINGS_AI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/incidents/${
      IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_AI]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/*`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events`,
  ),

  [PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_CALENDAR]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_CALENDAR
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
        ScheduledMaintenanceEventsRoutePath[
          PageMap
            .SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
        ]
      }`,
    ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
        ScheduledMaintenanceEventsRoutePath[
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
        ]
      }`,
    ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTIONS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[PageMap.SCHEDULED_MAINTENANCE_VIEW]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_OWNERS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_STATE_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_STATE_TIMELINE
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_DELETE
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_DESCRIPTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_DESCRIPTION
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_INTERNAL_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_INTERNAL_NOTE
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_CUSTOM_FIELDS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_SETTINGS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_NOTIFICATION_LOGS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_AI_LOGS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_RUNBOOKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_RUNBOOKS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_VIEW_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_PUBLIC_NOTE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_PUBLIC_NOTE
      ]
    }`,
  ),

  // Scheduled Maintenance Settings Routes
  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_STATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_STATE
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES_VIEW
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES_VIEW]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
        ScheduledMaintenanceEventsRoutePath[
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES_VIEW
        ]
      }`,
    ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CUSTOM_FIELDS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULES
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RUNBOOK_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RUNBOOK_RULES
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULES
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_REMINDER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_REMINDER_RULES
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RULES_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_MEASUREMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_MEASUREMENTS
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CALENDAR]: new Route(
    `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
      ScheduledMaintenanceEventsRoutePath[
        PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CALENDAR
      ]
    }`,
  ),

  [PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_PUBLIC_NOTE_APPROVAL]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/scheduled-maintenance-events/${
        ScheduledMaintenanceEventsRoutePath[
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_PUBLIC_NOTE_APPROVAL
        ]
      }`,
    ),

  [PageMap.SERVICE_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/*`,
  ),

  [PageMap.SERVICES]: new Route(`/dashboard/${RouteParams.ProjectID}/service`),

  // Service Settings Routes
  [PageMap.SERVICE_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.SERVICE_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.SERVICE_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.SERVICE_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),
  [PageMap.SERVICE_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_ARCHIVED]
    }`,
  ),

  [PageMap.SERVICES_GUIDED_SETUP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICES_GUIDED_SETUP]
    }`,
  ),

  [PageMap.SERVICE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW]
    }`,
  ),

  [PageMap.SERVICE_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_MONITORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_MONITORS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_DEPENDENCIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_DEPENDENCIES]
    }`,
  ),

  [PageMap.SERVICE_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_FEED]
    }`,
  ),

  [PageMap.SERVICE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_DELETE]
    }`,
  ),

  [PageMap.SERVICE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_LOGS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_TRACES]
    }`,
  ),

  [PageMap.SERVICE_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_METRICS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_PROFILES]
    }`,
  ),

  [PageMap.SERVICE_VIEW_EXCEPTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_EXCEPTIONS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_SOURCE_MAPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_SOURCE_MAPS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_ALERTS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_SLOS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_SLOS]
    }`,
  ),

  [PageMap.SERVICE_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.SERVICE_VIEW_DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_DATA_SECURITY]
    }`,
  ),

  [PageMap.SERVICE_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.SERVICE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/service/${
      ServiceRoutePath[PageMap.SERVICE_VIEW_AUDIT_LOGS]
    }`,
  ),

  // Code

  [PageMap.CODE_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/code/*`),

  [PageMap.CODE]: new Route(`/dashboard/${RouteParams.ProjectID}/code`),

  [PageMap.CODE_REPOSITORIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_REPOSITORIES]
    }`,
  ),

  [PageMap.CODE_REPOSITORY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_REPOSITORY_VIEW]
    }`,
  ),

  [PageMap.CODE_REPOSITORY_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_REPOSITORY_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.CODE_REPOSITORY_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_REPOSITORY_VIEW_DELETE]
    }`,
  ),

  [PageMap.CODE_REPOSITORY_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_REPOSITORY_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.CODE_REPOSITORY_VIEW_PRODUCTION_REVIEWS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_REPOSITORY_VIEW_PRODUCTION_REVIEWS]
    }`,
  ),

  [PageMap.CODE_TASK_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_TASK_VIEW]
    }`,
  ),

  [PageMap.CODE_TASK_VIEW_LOG]: new Route(
    `/dashboard/${RouteParams.ProjectID}/code/${
      CodeRoutePath[PageMap.CODE_TASK_VIEW_LOG]
    }`,
  ),

  // Where Tasks and Code Repositories used to be: they forward to Code.
  [PageMap.MOVED_AI_AGENT_TASKS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/${MOVED_CODE_ROOT_PATHS.tasks}/*`,
  ),

  [PageMap.MOVED_CODE_REPOSITORY_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/${MOVED_CODE_ROOT_PATHS.repositories}/*`,
  ),

  // Kubernetes

  [PageMap.KUBERNETES_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/*`,
  ),

  [PageMap.KUBERNETES_CLUSTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes`,
  ),

  [PageMap.KUBERNETES_COSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_COSTS]
    }`,
  ),

  [PageMap.KUBERNETES_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_COMPLIANCE]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACES]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACE_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_PODS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_PODS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENT_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENT_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSETS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSET_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSET_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSETS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSET_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSET_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_JOBS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_JOBS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_JOB_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_JOB_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOBS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOBS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOB_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOB_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_NODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_NODES]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_NODE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_NODE_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINERS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINER_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_PVCS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_PVCS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_PVC_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_PVC_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_PVS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_PVS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_PV_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_PV_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_HPAS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_HPAS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_HPA_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_HPA_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_VPAS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_VPAS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_VPA_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_VPA_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIGS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIG_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[
        PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIG_DETAIL
      ]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_ROUTES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_ROUTES]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_ROUTE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_ROUTE_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_SERVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_SERVICES]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_DETAIL]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DATA_SECURITY]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_AI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_AI]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_COSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_COSTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_MESH]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_MESH]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_METRICS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_TRACES]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_LOGS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_PROFILES]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_ALERTS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_OWNERS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_FEED]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DELETE]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.KUBERNETES_CLUSTER_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_CLUSTER_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.KUBERNETES_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_DOCUMENTATION]
    }`,
  ),

  // Kubernetes Settings Routes
  [PageMap.KUBERNETES_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.KUBERNETES_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.KUBERNETES_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.KUBERNETES_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.KUBERNETES_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.KUBERNETES_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/kubernetes/${
      KubernetesRoutePath[PageMap.KUBERNETES_ARCHIVED]
    }`,
  ),

  // Network Devices

  [PageMap.NETWORK_DEVICE_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/*`,
  ),

  [PageMap.NETWORK_DEVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices`,
  ),

  [PageMap.NETWORK_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_OVERVIEW]
    }`,
  ),

  [PageMap.NETWORK_TRAFFIC]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_TRAFFIC]
    }`,
  ),

  [PageMap.NETWORK_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_EVENTS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_INTERFACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_INTERFACES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_TABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_TABLES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_WIFI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_WIFI]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_SNMP_WALK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_SNMP_WALK]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_METRICS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_TRAFFIC]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_TRAFFIC]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_EVENTS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_MONITORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_MONITORS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_ALERTS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_LOGS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_DELETE]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_ARCHIVED]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_LINK_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_LINK_RULES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_AUTO_IMPORT_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_AUTO_IMPORT_RULES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_OID_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_OID_TEMPLATES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_DEVICE_ROLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_DEVICE_ROLES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_ADDRESS_NAMES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_ADDRESS_NAMES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_NAMING_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_NAMING_RULES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_SNMP_CREDENTIAL_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[
        PageMap.NETWORK_DEVICE_SETTINGS_SNMP_CREDENTIAL_PROFILES
      ]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_SETTINGS_ALERT_POLICIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_SETTINGS_ALERT_POLICIES]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_DISCOVERY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_DISCOVERY]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_TOPOLOGY]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_LATENCY_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_LATENCY_MATRIX]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_ENDPOINTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_ENDPOINTS]
    }`,
  ),

  [PageMap.NETWORK_DEVICE_LINKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_DEVICE_LINKS]
    }`,
  ),

  [PageMap.NETWORK_SNMP_WALK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-devices/${
      NetworkDeviceRoutePath[PageMap.NETWORK_SNMP_WALK]
    }`,
  ),

  // Network Sites

  [PageMap.NETWORK_SITE_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/*`,
  ),

  [PageMap.NETWORK_SITES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites`,
  ),

  [PageMap.NETWORK_SITE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_DEVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_DEVICES]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_MONITORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_MONITORS]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_CHILD_SITES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_CHILD_SITES]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_ENDPOINTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_ENDPOINTS]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_TRAFFIC]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_TRAFFIC]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_STATUS_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_STATUS_TIMELINE]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.NETWORK_SITE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_VIEW_DELETE]
    }`,
  ),

  [PageMap.NETWORK_SITE_MAP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_MAP]
    }`,
  ),

  [PageMap.NETWORK_SITE_ASSIGNMENT_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_ASSIGNMENT_RULES]
    }`,
  ),

  [PageMap.NETWORK_SITE_LINKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_LINKS]
    }`,
  ),

  [PageMap.NETWORK_SITE_SETTINGS_SITE_TYPES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/network-sites/${
      NetworkSiteRoutePath[PageMap.NETWORK_SITE_SETTINGS_SITE_TYPES]
    }`,
  ),

  // SLOs (Service Level Objectives)

  [PageMap.SLOS_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/slos/*`),

  [PageMap.SLOS]: new Route(`/dashboard/${RouteParams.ProjectID}/slos`),

  [PageMap.SLOS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_ARCHIVED]
    }`,
  ),

  [PageMap.SLOS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.SLOS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.SLOS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.SLOS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  // SLOs' Slack, Microsoft Teams and Mattermost rules
  [PageMap.SLOS_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_SLACK]
    }`,
  ),

  [PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]
    }`,
  ),

  [PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST]
    }`,
  ),

  [PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX]
    }`,
  ),

  [PageMap.SLOS_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLOS_WORKSPACE_CONNECTIONS]
    }`,
  ),

  [PageMap.SLO_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW]
    }`,
  ),

  [PageMap.SLO_VIEW_MONITORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_MONITORS]
    }`,
  ),

  [PageMap.SLO_VIEW_MONITOR_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_MONITOR_RULES]
    }`,
  ),

  [PageMap.SLO_VIEW_MONITOR_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_MONITOR_RULE_VIEW]
    }`,
  ),

  [PageMap.SLO_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_METRICS]
    }`,
  ),

  [PageMap.SLO_VIEW_MONTHLY_REPORT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_MONTHLY_REPORT]
    }`,
  ),

  [PageMap.SLO_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_FEED]
    }`,
  ),

  [PageMap.SLO_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.SLO_VIEW_CHARTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_CHARTS]
    }`,
  ),

  [PageMap.SLO_VIEW_BURN_RATE_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_BURN_RATE_RULES]
    }`,
  ),

  [PageMap.SLO_VIEW_ERROR_BUDGET_POLICY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_ERROR_BUDGET_POLICY]
    }`,
  ),

  [PageMap.SLO_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_ALERTS]
    }`,
  ),

  [PageMap.SLO_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.SLO_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.SLO_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_OWNERS]
    }`,
  ),

  [PageMap.SLO_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/slos/${
      SloRoutePath[PageMap.SLO_VIEW_DELETE]
    }`,
  ),

  // Docker

  [PageMap.DOCKER_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/*`,
  ),

  [PageMap.DOCKER_HOSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker`,
  ),

  [PageMap.DOCKER_HOST_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_CONTAINERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_CONTAINERS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_CONTAINER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_CONTAINER_DETAIL]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_METRICS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_LOGS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_TRACES]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_PROFILES]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_ALERTS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_DATA_SECURITY]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_OWNERS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_FEED]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_DELETE]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.DOCKER_HOST_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_HOST_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DOCKER_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_DOCUMENTATION]
    }`,
  ),

  // Docker Settings Routes
  [PageMap.DOCKER_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.DOCKER_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.DOCKER_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.DOCKER_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DOCKER_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.DOCKER_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker/${
      DockerRoutePath[PageMap.DOCKER_ARCHIVED]
    }`,
  ),

  // Podman

  [PageMap.PODMAN_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/*`,
  ),

  [PageMap.PODMAN_HOSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman`,
  ),

  [PageMap.PODMAN_HOST_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_CONTAINERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_CONTAINERS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_CONTAINER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_CONTAINER_DETAIL]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_METRICS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_LOGS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_TRACES]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_PROFILES]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_ALERTS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_DATA_SECURITY]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_OWNERS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_FEED]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_DELETE]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.PODMAN_HOST_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_HOST_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.PODMAN_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_DOCUMENTATION]
    }`,
  ),

  // Podman Settings Routes
  [PageMap.PODMAN_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.PODMAN_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.PODMAN_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.PODMAN_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.PODMAN_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.PODMAN_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/podman/${
      PodmanRoutePath[PageMap.PODMAN_ARCHIVED]
    }`,
  ),

  // Proxmox

  [PageMap.PROXMOX_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/*`,
  ),

  [PageMap.PROXMOX_CLUSTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_NODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_NODES]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_NODE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_NODE_DETAIL]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_GUESTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_GUESTS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_GUEST_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_GUEST_DETAIL]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_STORAGE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_STORAGE]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_STORAGE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_STORAGE_DETAIL]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_METRICS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_LOGS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_ALERTS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_OWNERS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_FEED]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_DELETE]
    }`,
  ),

  [PageMap.PROXMOX_CLUSTER_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_CLUSTER_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.PROXMOX_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_DOCUMENTATION]
    }`,
  ),

  [PageMap.PROXMOX_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.PROXMOX_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.PROXMOX_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.PROXMOX_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.PROXMOX_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.PROXMOX_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/proxmox/${
      ProxmoxRoutePath[PageMap.PROXMOX_ARCHIVED]
    }`,
  ),

  // OpenStack

  [PageMap.OPENSTACK_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/*`,
  ),

  [PageMap.OPENSTACK_CLOUDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SERVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SERVICES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SERVICE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SERVICE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISORS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISOR_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_HYPERVISOR_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_INSTANCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_INSTANCES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_INSTANCE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_INSTANCE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_NETWORKS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_ROUTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_ROUTERS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_ROUTER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_ROUTER_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_BARE_METAL_NODE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IPS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_VOLUMES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_VOLUMES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_VOLUME_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_VOLUME_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOLS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOLS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOL_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_STORAGE_POOL_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_IMAGES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_IMAGES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_FLAVORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_FLAVORS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_FLAVOR_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_FLAVOR_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AVAILABILITY_ZONE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AGGREGATE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SUBNETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SUBNETS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SUBNET_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SUBNET_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IP_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_FLOATING_IP_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENT_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_NETWORK_AGENT_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SNAPSHOTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SNAPSHOTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_IMAGE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_IMAGE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_STACKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_STACKS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_STACK_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_STACK_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTERS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_CONTAINER_CLUSTER_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SHARES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SHARES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SHARE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SHARE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCERS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCER_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCER_POOL_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_LOAD_BALANCER_POOL_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AMPHORA_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AMPHORA_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DATABASE_INSTANCE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DNS_ZONE_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINERS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_OBJECT_CONTAINER_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DOMAINS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DOMAINS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE_DEPENDENCY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_CONTROL_PLANE_DEPENDENCY]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_PROJECTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_PROJECTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_PROJECT_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_PROJECT_DETAIL]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_RECOMMENDATIONS]
    }`,
  ),
  [PageMap.OPENSTACK_CLOUD_VIEW_CAPACITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_CAPACITY]
    }`,
  ),
  [PageMap.OPENSTACK_CLOUD_VIEW_SPEND]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SPEND]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_STATUS_PAGES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_STATUS_PAGES]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_METRICS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_LOGS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_TRACES]
    }`,
  ),
  [PageMap.OPENSTACK_CLOUD_VIEW_CHECKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_CHECKS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_ALERTS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_OWNERS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_FEED]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DELETE]
    }`,
  ),

  [PageMap.OPENSTACK_CLOUD_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_CLOUD_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.OPENSTACK_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_DOCUMENTATION]
    }`,
  ),

  [PageMap.OPENSTACK_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.OPENSTACK_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.OPENSTACK_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.OPENSTACK_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.OPENSTACK_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.OPENSTACK_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/openstack/${
      OpenStackRoutePath[PageMap.OPENSTACK_ARCHIVED]
    }`,
  ),
  // VMware

  [PageMap.VMWARE_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/*`,
  ),

  [PageMap.VMWARE_VCENTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_HOSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_HOSTS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_HOST_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_HOST_DETAIL]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINES]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_VIRTUAL_MACHINE_DETAIL]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_DATASTORES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_DATASTORES]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_DATASTORE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_DATASTORE_DETAIL]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_CLUSTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_CLUSTERS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_CLUSTER_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_CLUSTER_DETAIL]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_RESOURCE_POOLS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_RESOURCE_POOLS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_METRICS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_LOGS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_ALERTS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_OWNERS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_FEED]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_DELETE]
    }`,
  ),

  [PageMap.VMWARE_VCENTER_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_VCENTER_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.VMWARE_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_DOCUMENTATION]
    }`,
  ),

  [PageMap.VMWARE_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.VMWARE_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.VMWARE_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.VMWARE_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.VMWARE_SETTINGS_HEALTH_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_SETTINGS_HEALTH_RULES]
    }`,
  ),

  [PageMap.VMWARE_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.VMWARE_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/vmware/${
      VMwareRoutePath[PageMap.VMWARE_ARCHIVED]
    }`,
  ),

  // XCP-ng

  [PageMap.XCP_NG_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/*`,
  ),

  [PageMap.XCP_NG_POOLS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng`,
  ),

  [PageMap.XCP_NG_POOL_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_HOSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_HOSTS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_HOST_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_HOST_DETAIL]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_VMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_VMS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_VM_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_VM_DETAIL]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_STORAGE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_STORAGE]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_STORAGE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_STORAGE_DETAIL]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_METRICS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_LOGS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_ALERTS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_FEED]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_OWNERS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.XCP_NG_POOL_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOL_VIEW_DELETE]
    }`,
  ),

  [PageMap.XCP_NG_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_DOCUMENTATION]
    }`,
  ),

  [PageMap.XCP_NG_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.XCP_NG_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.XCP_NG_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.XCP_NG_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.XCP_NG_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.XCP_NG_POOLS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_POOLS_ARCHIVED]
    }`,
  ),

  [PageMap.XCP_NG_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_CONNECTIONS]
    }`,
  ),

  [PageMap.XCP_NG_CONNECTION_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/xcp-ng/${
      XcpNgRoutePath[PageMap.XCP_NG_CONNECTION_VIEW]
    }`,
  ),

  // IoT

  [PageMap.IOT_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/iot/*`),

  [PageMap.IOT_FLEETS]: new Route(`/dashboard/${RouteParams.ProjectID}/iot`),

  [PageMap.IOT_FLEET_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_DEVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_DEVICES]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_DEVICE_REGISTRY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_DEVICE_REGISTRY]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_DEVICE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_DEVICE_DETAIL]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_METRICS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_LOGS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_ALERTS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_OWNERS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_DELETE]
    }`,
  ),

  [PageMap.IOT_FLEET_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_FLEET_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.IOT_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_DOCUMENTATION]
    }`,
  ),

  [PageMap.IOT_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.IOT_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.IOT_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.IOT_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.IOT_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.IOT_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/iot/${
      IoTRoutePath[PageMap.IOT_ARCHIVED]
    }`,
  ),

  // Docker Swarm

  [PageMap.DOCKER_SWARM_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/*`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_NODES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_NODES]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_NODE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_NODE_DETAIL]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SERVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_SERVICES]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SERVICE_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_SERVICE_DETAIL]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_TASKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_TASKS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_TASK_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_TASK_DETAIL]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_STACKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_STACKS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_NETWORKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_NETWORKS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SECRETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_SECRETS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_CONFIGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_CONFIGS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_VOLUMES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_VOLUMES]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_METRICS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_LOGS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_ALERTS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[
        PageMap.DOCKER_SWARM_CLUSTER_VIEW_SCHEDULED_MAINTENANCE
      ]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_OWNERS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_FEED]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_DELETE]
    }`,
  ),

  [PageMap.DOCKER_SWARM_CLUSTER_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_CLUSTER_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.DOCKER_SWARM_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_DOCUMENTATION]
    }`,
  ),

  [PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.DOCKER_SWARM_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.DOCKER_SWARM_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/docker-swarm/${
      DockerSwarmRoutePath[PageMap.DOCKER_SWARM_ARCHIVED]
    }`,
  ),

  // Ceph

  [PageMap.CEPH_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/ceph/*`),

  [PageMap.CEPH_CLUSTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_OSDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_OSDS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_OSD_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_OSD_DETAIL]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_POOLS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_POOLS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_POOL_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_POOL_DETAIL]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_DAEMONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_DAEMONS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_CLUSTER_LOG]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_CLUSTER_LOG]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_METRICS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_LOGS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_ALERTS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_OWNERS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_FEED]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_DELETE]
    }`,
  ),

  [PageMap.CEPH_CLUSTER_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_CLUSTER_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.CEPH_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_DOCUMENTATION]
    }`,
  ),

  [PageMap.CEPH_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.CEPH_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.CEPH_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.CEPH_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.CEPH_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.CEPH_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ceph/${
      CephRoutePath[PageMap.CEPH_ARCHIVED]
    }`,
  ),

  // Storage Arrays

  [PageMap.STORAGE_ARRAYS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/*`,
  ),

  [PageMap.STORAGE_ARRAYS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_VOLUMES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_VOLUMES]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_VOLUME_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_VOLUME_DETAIL]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_HOSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_HOSTS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_HOST_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_HOST_DETAIL]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_REPLICATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_REPLICATION]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_HARDWARE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_HARDWARE]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_DIRECTORIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_DIRECTORIES]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_INVENTORY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_INVENTORY]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_INVENTORY_PART]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_INVENTORY_PART]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_FILE_SYSTEMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_FILE_SYSTEMS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_FILE_SYSTEM_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_FILE_SYSTEM_DETAIL]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_BUCKETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_BUCKETS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_BUCKET_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_BUCKET_DETAIL]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_INSIGHTS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_METRICS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_LOGS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_ALERTS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_OWNERS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_FEED]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_DELETE]
    }`,
  ),

  [PageMap.STORAGE_ARRAY_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAY_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_DOCUMENTATION]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_ARCHIVED]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_CONNECTIONS]
    }`,
  ),

  [PageMap.STORAGE_ARRAYS_CONNECTION_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/storage-arrays/${
      StorageArrayRoutePath[PageMap.STORAGE_ARRAYS_CONNECTION_VIEW]
    }`,
  ),

  // Hosts

  [PageMap.HOST_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/host/*`),

  [PageMap.HOSTS]: new Route(`/dashboard/${RouteParams.ProjectID}/host`),

  [PageMap.HOST_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW]
    }`,
  ),

  [PageMap.HOST_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.HOST_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.HOST_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.HOST_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.HOST_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.HOST_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_METRICS]
    }`,
  ),

  [PageMap.HOST_VIEW_PROCESSES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_PROCESSES]
    }`,
  ),

  [PageMap.HOST_VIEW_PROCESS_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_PROCESS_VIEW]
    }`,
  ),

  [PageMap.HOST_VIEW_SERVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SERVICES]
    }`,
  ),

  [PageMap.HOST_VIEW_SERVICE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SERVICE_VIEW]
    }`,
  ),

  [PageMap.HOST_VIEW_SYSTEMD_UNITS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SYSTEMD_UNITS]
    }`,
  ),

  [PageMap.HOST_VIEW_SYSTEMD_UNIT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SYSTEMD_UNIT_VIEW]
    }`,
  ),

  [PageMap.HOST_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_LOGS]
    }`,
  ),

  [PageMap.HOST_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.HOST_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_TRACES]
    }`,
  ),

  [PageMap.HOST_VIEW_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_PROFILES]
    }`,
  ),

  [PageMap.HOST_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.HOST_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_ALERTS]
    }`,
  ),

  [PageMap.HOST_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.HOST_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_OWNERS]
    }`,
  ),

  [PageMap.HOST_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_FEED]
    }`,
  ),

  [PageMap.HOST_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.HOST_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_DELETE]
    }`,
  ),

  [PageMap.HOST_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.HOST_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.HOST_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_DOCUMENTATION]
    }`,
  ),

  // Host Settings Routes
  [PageMap.HOST_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.HOST_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.HOST_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.HOST_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.HOST_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.HOST_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_ARCHIVED]
    }`,
  ),

  [PageMap.HOST_COLLECTOR_CONFIGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_COLLECTOR_CONFIGS]
    }`,
  ),

  [PageMap.HOST_COLLECTOR_CONFIG_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_COLLECTOR_CONFIG_VIEW]
    }`,
  ),

  [PageMap.HOST_CREDENTIAL_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/host/${
      HostRoutePath[PageMap.HOST_CREDENTIAL_PROFILES]
    }`,
  ),

  // Serverless Functions
  [PageMap.SERVERLESS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/*`,
  ),

  [PageMap.SERVERLESS_FUNCTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_METRICS]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_LOGS]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_TRACES]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_INSTANCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_INSTANCES]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.SERVERLESS_FUNCTION_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_FUNCTION_VIEW_DELETE]
    }`,
  ),

  [PageMap.SERVERLESS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.SERVERLESS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.SERVERLESS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_ARCHIVED]
    }`,
  ),

  [PageMap.SERVERLESS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.SERVERLESS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/serverless/${
      ServerlessRoutePath[PageMap.SERVERLESS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  // App Platforms
  [PageMap.APP_PLATFORMS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/*`,
  ),

  [PageMap.APP_PLATFORMS_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENTS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_APPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_APPS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APPS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APP_DETAIL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_APP_DETAIL]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_METRICS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_LOGS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_TRACES]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_INSTANCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_INSTANCES]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_FEED]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_OWNERS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[
        PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_DOCUMENTATION
      ]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_DELETE]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ENVIRONMENT_VIEW_ALERTS]
    }`,
  ),

  [PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.APP_PLATFORMS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/app-platforms/${
      AppPlatformsRoutePath[PageMap.APP_PLATFORMS_ARCHIVED]
    }`,
  ),

  // Cloud: its accounts, every resource in them, and the way to connect one
  [PageMap.CLOUD_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/*`,
  ),

  [PageMap.CLOUD_HOME]: new Route(`/dashboard/${RouteParams.ProjectID}/cloud`),

  [PageMap.CLOUD_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud`,
  ),

  [PageMap.CLOUD_COSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_COSTS]
    }`,
  ),

  [PageMap.CLOUD_SAVINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SAVINGS]
    }`,
  ),

  [PageMap.CLOUD_COMMITMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_COMMITMENTS]
    }`,
  ),

  [PageMap.CLOUD_SETTINGS_COSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SETTINGS_COSTS]
    }`,
  ),

  [PageMap.CLOUD_SCHEDULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SCHEDULES]
    }`,
  ),

  [PageMap.CLOUD_BUDGETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_BUDGETS]
    }`,
  ),

  [PageMap.CLOUD_BUDGET_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_BUDGET_VIEW]
    }`,
  ),

  [PageMap.CLOUD_FORECAST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_FORECAST]
    }`,
  ),

  [PageMap.CLOUD_REPORTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_REPORTS]
    }`,
  ),

  [PageMap.CLOUD_COST_GROUPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_COST_GROUPS]
    }`,
  ),

  [PageMap.CLOUD_COST_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_COST_VIEW]
    }`,
  ),

  [PageMap.CLOUD_COST_GROUP_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_COST_GROUP_VIEW]
    }`,
  ),

  [PageMap.CLOUD_TAGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_TAGS]
    }`,
  ),

  [PageMap.CLOUD_MONITORED_RESOURCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_MONITORED_RESOURCES]
    }`,
  ),

  [PageMap.CLOUD_CONNECT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_CONNECT]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_METRICS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_LOGS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_SECURITY_EVENTS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_FEED]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_DELETE]
    }`,
  ),

  [PageMap.CLOUD_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.CLOUD_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.CLOUD_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ARCHIVED]
    }`,
  ),

  [PageMap.CLOUD_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.CLOUD_SETTINGS_SAVINGS_AI_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SETTINGS_SAVINGS_AI_RULES]
    }`,
  ),

  [PageMap.CLOUD_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_ALERTS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_CHANGES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_CHANGES]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_DATA_SECURITY]
    }`,
  ),

  [PageMap.CLOUD_RESOURCE_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_RESOURCE_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNTS]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_RESOURCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_RESOURCES]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_CHANGES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_CHANGES]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_DELETE]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_FEED]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_COSTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_COSTS]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_TAGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_TAGS]
    }`,
  ),

  [PageMap.CLOUD_ACCOUNT_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/cloud/${
      CloudRoutePath[PageMap.CLOUD_ACCOUNT_VIEW_RECOMMENDATIONS]
    }`,
  ),

  // Databases
  [PageMap.DATABASE_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/*`,
  ),

  [PageMap.DATABASE_SERVERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases`,
  ),

  [PageMap.DATABASE_SERVER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_METRICS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_LOGS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_TRACES]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_ALERTS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_DATA_SECURITY]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_FEED]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_OWNERS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_ENDPOINTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_ENDPOINTS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_AI_INSIGHTS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_AI_LOGS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_AI_AGENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_AI_AGENT]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.DATABASE_SERVER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SERVER_VIEW_DELETE]
    }`,
  ),

  [PageMap.DATABASE_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_DOCUMENTATION]
    }`,
  ),

  [PageMap.DATABASE_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.DATABASE_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.DATABASE_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.DATABASE_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.DATABASE_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/databases/${
      DatabaseRoutePath[PageMap.DATABASE_ARCHIVED]
    }`,
  ),

  // Queues
  [PageMap.MESSAGE_QUEUE_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/*`,
  ),

  [PageMap.MESSAGE_QUEUES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_TOPOLOGY]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_TRACES]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_METRICS]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_DELETE]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.MESSAGE_QUEUE_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUE_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_ARCHIVED]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_TOPOLOGY]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_DOCUMENTATION]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES_VIEW]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/queues/${
      MessageQueueRoutePath[PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES_VIEW]
    }`,
  ),

  // Real User Monitoring
  [PageMap.RUM_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/rum/*`),

  [PageMap.RUM_APPLICATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum`,
  ),

  [PageMap.RUM_APPLICATION_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_RECOMMENDATIONS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_METRICS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_LOGS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_TRACES]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_CLIENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_CLIENTS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_VIEW]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_AUDIT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_AUDIT]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_USERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_USERS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_USER_FLOWS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_USER_FLOWS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_USERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_USERS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_PERSON]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_PERSON]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_SESSIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_SESSIONS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_EVENTS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_FUNNELS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_FUNNELS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_RETENTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_RETENTION]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_PRODUCT_ANALYTICS_SETTINGS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_SETTINGS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_FRUSTRATION_SIGNALS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[
        PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_FRUSTRATION_SIGNALS
      ]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_HEALTH]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_HEALTH]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SESSION_REPLAY_DOCUMENTATION]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_DOCUMENTATION]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.RUM_APPLICATION_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_APPLICATION_VIEW_DELETE]
    }`,
  ),

  [PageMap.RUM_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.RUM_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.RUM_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_ARCHIVED]
    }`,
  ),

  [PageMap.RUM_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.RUM_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.RUM_SETTINGS_SESSION_REPLAY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/rum/${
      RumRoutePath[PageMap.RUM_SETTINGS_SESSION_REPLAY]
    }`,
  ),

  // Dashboards

  [PageMap.DASHBOARDS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/*`,
  ),

  [PageMap.DASHBOARDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards`,
  ),

  [PageMap.DASHBOARDS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_ARCHIVED]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_OVERVIEW]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_DELETE]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW_BRANDING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_BRANDING]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW_AUTHENTICATION_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_AUTHENTICATION_SETTINGS]
    }`,
  ),

  [PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS]
    }`,
  ),
  [PageMap.DASHBOARD_VIEW_PRIVATE_USERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_PRIVATE_USERS]
    }`,
  ),
  [PageMap.DASHBOARD_VIEW_SINGLE_SIGN_ON]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_SINGLE_SIGN_ON]
    }`,
  ),
  [PageMap.DASHBOARD_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_OWNERS]
    }`,
  ),
  [PageMap.DASHBOARD_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_VIEW_AUDIT_LOGS]
    }`,
  ),
  [PageMap.DASHBOARDS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.DASHBOARDS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.DASHBOARDS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.DASHBOARDS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),
  [PageMap.DASHBOARDS_SETTINGS_DATA_SOURCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_SETTINGS_DATA_SOURCES]
    }`,
  ),
  [PageMap.DASHBOARDS_SETTINGS_DATA_SOURCE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARDS_SETTINGS_DATA_SOURCE_VIEW]
    }`,
  ),

  [PageMap.DASHBOARD_PLAYLISTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_PLAYLISTS]
    }`,
  ),

  [PageMap.DASHBOARD_PLAYLIST_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_PLAYLIST_VIEW]
    }`,
  ),

  [PageMap.DASHBOARD_PLAYLIST_PLAY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/dashboards/${
      DashboardsRoutePath[PageMap.DASHBOARD_PLAYLIST_PLAY]
    }`,
  ),

  // Status Pages

  [PageMap.STATUS_PAGES_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/*`,
  ),

  [PageMap.STATUS_PAGES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages`,
  ),

  [PageMap.STATUS_PAGES_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_ARCHIVED]
    }`,
  ),

  [PageMap.STATUS_PAGES_GUIDED_SETUP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_GUIDED_SETUP]
    }`,
  ),

  [PageMap.STATUS_PAGE_ANNOUNCEMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_ANNOUNCEMENTS]
    }`,
  ),

  [PageMap.ANNOUNCEMENT_CREATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.ANNOUNCEMENT_CREATE]
    }`,
  ),

  [PageMap.ANNOUNCEMENT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.ANNOUNCEMENT_VIEW]
    }`,
  ),

  [PageMap.ANNOUNCEMENT_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.ANNOUNCEMENT_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.ANNOUNCEMENT_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.ANNOUNCEMENT_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.ANNOUNCEMENT_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.ANNOUNCEMENT_VIEW_DELETE]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_BRANDING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_BRANDING]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_REPORTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_REPORTS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_GROUPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_GROUPS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_MONITOR_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_MONITOR_RULES]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_MONITOR_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_MONITOR_RULE_VIEW]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULES]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULE_VIEW]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_DELETE]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_DOMAINS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_DOMAINS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_SUBSCRIBERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_SUBSCRIBERS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_PRIVATE_USERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_PRIVATE_USERS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_ANNOUNCEMENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_ANNOUNCEMENTS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_EMBEDDED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_EMBEDDED]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_SUBSCRIBER_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_SUBSCRIBER_SETTINGS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_SSO]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_SSO]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_SCIM]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_SCIM]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_CUSTOM_HTML_CSS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_CUSTOM_HTML_CSS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_RESOURCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_RESOURCES]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_MCP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_MCP]
    }`,
  ),

  [PageMap.STATUS_PAGE_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGE_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  // Status Pages Settings Routes
  [PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[
        PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES_VIEW
      ]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[
        PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES
      ]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES_VIEW]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/status-pages/${
        StatusPagesRoutePath[
          PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES_VIEW
        ]
      }`,
    ),

  [PageMap.STATUS_PAGES_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.STATUS_PAGES_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/status-pages/${
      StatusPagesRoutePath[PageMap.STATUS_PAGES_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.AUTOMATION_SCRIPTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/automation-scripts/`,
  ),

  [PageMap.ON_CALL_DUTY_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/*`,
  ),

  [PageMap.ON_CALL_DUTY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/policies`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULES]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_DELETE]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_LAYERS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OVERRIDES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OVERRIDES]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/policies`,
  ),

  [PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_READINESS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_READINESS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_GUIDED_SETUP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_GUIDED_SETUP]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_CALENDAR_FEEDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_CALENDAR_FEEDS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_HOLIDAY_CALENDAR_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDAR_VIEW]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_EXECUTION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_EXECUTION_LOGS]
    }`,
  ),

  [PageMap.ON_CALLDUTY_USER_TIME_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALLDUTY_USER_TIME_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES]}`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_USER_OVERRIDES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_USER_OVERRIDES]
    }`,
  ),

  // on call policy owners.
  [PageMap.ON_CALL_DUTY_POLICY_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_OWNERS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW]
    }`,
  ),

  // on call slack
  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTIONS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_DELETE]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOG_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOG_VIEW]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION]
    }`,
  ),

  // On-Call Duty Settings Routes
  [PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_LABEL_RULE_VIEW]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
        OnCallDutyRoutePath[
          PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_LABEL_RULE_VIEW
        ]
      }`,
    ),

  [PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_LABEL_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_OWNER_RULE_VIEW]:
    new Route(
      `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
        OnCallDutyRoutePath[
          PageMap.ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_OWNER_RULE_VIEW
        ]
      }`,
    ),

  [PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_OWNER_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS]
    }`,
  ),

  // Incoming Call Policy Routes
  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_ESCALATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_ESCALATION
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOGS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOG_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_LOG_VIEW
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_OWNERS]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[
        PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_SETTINGS
      ]
    }`,
  ),

  [PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/on-call-duty/${
      OnCallDutyRoutePath[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW_DELETE]
    }`,
  ),

  [PageMap.REPORTS]: new Route(`/dashboard/${RouteParams.ProjectID}/reports/`),

  [PageMap.ERROR_TRACKER]: new Route(
    `/dashboard/${RouteParams.ProjectID}/error-tracker/`,
  ),

  // Logs Product Routes
  [PageMap.LOGS_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/logs/*`),

  [PageMap.LOGS]: new Route(`/dashboard/${RouteParams.ProjectID}/logs`),

  [PageMap.LOGS_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_INSIGHTS]
    }`,
  ),

  [PageMap.LOGS_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_DOCUMENTATION]
    }`,
  ),

  [PageMap.LOGS_SETTINGS_PIPELINES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_SETTINGS_PIPELINES]
    }`,
  ),

  [PageMap.LOGS_SETTINGS_PIPELINE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_SETTINGS_PIPELINE_VIEW]
    }`,
  ),

  [PageMap.LOGS_SETTINGS_DROP_FILTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_SETTINGS_DROP_FILTERS]
    }`,
  ),

  [PageMap.LOGS_SETTINGS_DROP_FILTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_SETTINGS_DROP_FILTER_VIEW]
    }`,
  ),

  [PageMap.LOGS_SETTINGS_SCRUB_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_SETTINGS_SCRUB_RULES]
    }`,
  ),

  [PageMap.LOGS_SETTINGS_RECORDING_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_SETTINGS_RECORDING_RULES]
    }`,
  ),

  [PageMap.LOGS_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_AI_INSIGHTS]
    }`,
  ),

  [PageMap.LOGS_AI_INSIGHT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_AI_INSIGHT_VIEW]
    }`,
  ),

  [PageMap.LOGS_AI_ACTIVITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_AI_ACTIVITY]
    }`,
  ),

  [PageMap.LOGS_AI_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/logs/${
      LogsRoutePath[PageMap.LOGS_AI_SETTINGS]
    }`,
  ),

  // Security Events Product Routes
  [PageMap.SECURITY_EVENTS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/*`,
  ),

  [PageMap.SECURITY_EVENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events`,
  ),

  [PageMap.SECURITY_EVENTS_CORRELATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CORRELATE]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_HUNTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_HUNTS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_HUNT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_HUNT_VIEW]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_HUNT_LIBRARY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_HUNT_LIBRARY]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_CAMPAIGNS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CAMPAIGNS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_DETECTION_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_DETECTION_RULES]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WATCHLISTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_WATCHLISTS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WATCHLIST_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_WATCHLIST_VIEW]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_MONITORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_MONITORS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CONNECTIONS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_THREAT_INTEL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_THREAT_INTEL]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_DOCUMENTATION]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_OVERVIEW]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_ENTITIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ENTITIES]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_RULE_LIBRARY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_RULE_LIBRARY]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_ATTACK_COVERAGE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ATTACK_COVERAGE]
    }`,
  ),

  [PageMap.SECURITY_CASES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASES]
    }`,
  ),

  [PageMap.SECURITY_CASES_ASSIGNED_TO_ME]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASES_ASSIGNED_TO_ME]
    }`,
  ),

  [PageMap.SECURITY_CASES_UNASSIGNED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASES_UNASSIGNED]
    }`,
  ),

  [PageMap.SECURITY_CASES_CLOSED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASES_CLOSED]
    }`,
  ),

  [PageMap.SECURITY_CASES_ALL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASES_ALL]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_TIMELINE]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_STORY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_STORY]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_DETECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_DETECTIONS]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_ENTITIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_ENTITIES]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_CONNECTED_SIGNALS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_CONNECTED_SIGNALS]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_EVIDENCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_EVIDENCE]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_TASKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_TASKS]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_NOTES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_NOTES]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.SECURITY_CASE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW_DELETE]
    }`,
  ),

  [PageMap.SECURITY_PLAYBOOKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_PLAYBOOKS]
    }`,
  ),

  [PageMap.SECURITY_PLAYBOOK_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_PLAYBOOK_VIEW]
    }`,
  ),

  [PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[
        PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL
      ]
    }`,
  ),

  [PageMap.SECURITY_PLAYBOOK_RUNS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_PLAYBOOK_RUNS]
    }`,
  ),

  [PageMap.SECURITY_AUTOMATIC_RESPONSE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_AUTOMATIC_RESPONSE]
    }`,
  ),

  [PageMap.SECURITY_BLOCKLIST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_BLOCKLIST]
    }`,
  ),

  [PageMap.SECURITY_BLOCKLIST_FEEDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_BLOCKLIST_FEEDS]
    }`,
  ),

  [PageMap.SECURITY_BLOCKLIST_FEED_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_BLOCKLIST_FEED_VIEW]
    }`,
  ),

  [PageMap.SECURITY_PROTECTED_ENTITIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_PROTECTED_ENTITIES]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[
        PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK
      ]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[
        PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
      ]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[
        PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
      ]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[
        PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX
      ]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTIONS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_AI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_AI]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[
        PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATE_VIEW
      ]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_ENTITY_RISK]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ENTITY_RISK]
    }`,
  ),

  [PageMap.SECURITY_EVENTS_ENTITY_RISK_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/security-events/${
      SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ENTITY_RISK_VIEW]
    }`,
  ),

  // Data Security Product Routes
  [PageMap.DATA_SECURITY_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/*`,
  ),

  [PageMap.DATA_SECURITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security`,
  ),

  [PageMap.DATA_SECURITY_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_OVERVIEW]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORES]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORES_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORES_ARCHIVED]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_INSIDE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_INSIDE]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_ACCESS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_ACCESS]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_ISSUES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_ISSUES]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_FLOWS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_FLOWS]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_SCANS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_SCANS]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_TIMELINE]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_IMPACT_ASSESSMENT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_IMPACT_ASSESSMENT]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DATA_SECURITY_STORE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_STORE_VIEW_DELETE]
    }`,
  ),

  [PageMap.DATA_SECURITY_ISSUES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_ISSUES]
    }`,
  ),

  [PageMap.DATA_SECURITY_ISSUE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_ISSUE_VIEW]
    }`,
  ),

  [PageMap.DATA_SECURITY_ISSUE_VIEW_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_ISSUE_VIEW_TIMELINE]
    }`,
  ),

  [PageMap.DATA_SECURITY_ISSUE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_ISSUE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.DATA_SECURITY_ISSUE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_ISSUE_VIEW_DELETE]
    }`,
  ),

  [PageMap.DATA_SECURITY_SENSITIVE_DATA]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SENSITIVE_DATA]
    }`,
  ),

  [PageMap.DATA_SECURITY_TELEMETRY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_TELEMETRY]
    }`,
  ),

  [PageMap.DATA_SECURITY_FLOWS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_FLOWS]
    }`,
  ),

  [PageMap.DATA_SECURITY_ACCESS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_ACCESS]
    }`,
  ),

  [PageMap.DATA_SECURITY_IDENTITY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_IDENTITY_VIEW]
    }`,
  ),

  [PageMap.DATA_SECURITY_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_COMPLIANCE]
    }`,
  ),

  [PageMap.DATA_SECURITY_REVIEW_DRAFTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_REVIEW_DRAFTS]
    }`,
  ),

  [PageMap.DATA_SECURITY_AUDIT_EVIDENCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_AUDIT_EVIDENCE]
    }`,
  ),

  [PageMap.DATA_SECURITY_AI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_AI]
    }`,
  ),

  [PageMap.DATA_SECURITY_SCANS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SCANS]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_DATA_TYPES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_DATA_TYPES]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_CHECKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_CHECKS]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_RESIDENCY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_RESIDENCY]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_SCANNING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_SCANNING]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_AI]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_AI]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.DATA_SECURITY_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  [PageMap.DATA_SECURITY_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-security/${
      DataSecurityRoutePath[PageMap.DATA_SECURITY_DOCUMENTATION]
    }`,
  ),

  // Data Observability Product Routes
  [PageMap.DATA_OBSERVABILITY_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/*`,
  ),

  [PageMap.DATA_OBSERVABILITY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability`,
  ),

  [PageMap.DATA_OBSERVABILITY_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_OVERVIEW]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLES_DROPPED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLES_DROPPED]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLES_UNUSED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLES_UNUSED]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_COLUMNS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_COLUMNS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_METRICS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_TIMELINE]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SERVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SERVICES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_OWNERS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_LINEAGE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_LINEAGE]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_CHECKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_CHECKS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_TABLE_VIEW_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_TABLE_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_TABLE_VIEW_DELETE]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_STORES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_STORE_VIEW]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_TABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_STORE_VIEW_TABLES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_STORE_VIEW_RECOMMENDATIONS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_STORE_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_STORE_VIEW_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SCHEMA_CHANGES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_SCHEMA_CHANGES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_RECOMMENDATIONS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_OWNERS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_CIRCUIT_BREAKER]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_PIPELINE_VIEW_CIRCUIT_BREAKER
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_ISSUES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_ISSUES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_PIPELINES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_PIPELINES]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_DATA_PRODUCTS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_RECONCILIATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_RECONCILIATIONS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULES
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SETTINGS_PIPELINE_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_SETTINGS_PIPELINE_OWNER_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULES
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULE_VIEW
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_SETTINGS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_STORAGE_PATHS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_STORAGE_PATHS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_BI_DASHBOARDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_BI_DASHBOARDS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_SPEND]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_SPEND]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_LINEAGE_MAP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_LINEAGE_MAP]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_SETTINGS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_AUDIT_LOGS
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[
        PageMap.DATA_OBSERVABILITY_DATA_PRODUCT_VIEW_DELETE
      ]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_CHECKS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_CHECKS]
    }`,
  ),

  [PageMap.DATA_OBSERVABILITY_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/data-observability/${
      DataObservabilityRoutePath[PageMap.DATA_OBSERVABILITY_DOCUMENTATION]
    }`,
  ),

  // Metrics Product Routes
  [PageMap.METRICS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/*`,
  ),

  [PageMap.METRICS]: new Route(`/dashboard/${RouteParams.ProjectID}/metrics`),

  [PageMap.METRICS_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_INSIGHTS]
    }`,
  ),

  [PageMap.METRIC_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRIC_VIEW]
    }`,
  ),

  [PageMap.METRICS_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_DOCUMENTATION]
    }`,
  ),

  [PageMap.METRICS_PROMQL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_PROMQL]
    }`,
  ),

  [PageMap.METRICS_SETTINGS_PIPELINE_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_SETTINGS_PIPELINE_RULES]
    }`,
  ),

  [PageMap.METRICS_SETTINGS_RECORDING_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_SETTINGS_RECORDING_RULES]
    }`,
  ),

  [PageMap.METRICS_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_AI_INSIGHTS]
    }`,
  ),

  [PageMap.METRICS_AI_INSIGHT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_AI_INSIGHT_VIEW]
    }`,
  ),

  [PageMap.METRICS_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_AI_LOGS]
    }`,
  ),

  [PageMap.METRICS_AI_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/metrics/${
      MetricsRoutePath[PageMap.METRICS_AI_SETTINGS]
    }`,
  ),

  // Traces Product Routes
  [PageMap.TRACES_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/*`,
  ),

  [PageMap.TRACES]: new Route(`/dashboard/${RouteParams.ProjectID}/traces`),

  [PageMap.TRACES_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_INSIGHTS]
    }`,
  ),

  [PageMap.TRACE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACE_VIEW]
    }`,
  ),

  [PageMap.TRACES_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_DOCUMENTATION]
    }`,
  ),

  [PageMap.TRACES_SETTINGS_PIPELINES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_SETTINGS_PIPELINES]
    }`,
  ),

  [PageMap.TRACES_SETTINGS_PIPELINE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_SETTINGS_PIPELINE_VIEW]
    }`,
  ),

  [PageMap.TRACES_SETTINGS_DROP_FILTERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_SETTINGS_DROP_FILTERS]
    }`,
  ),

  [PageMap.TRACES_SETTINGS_DROP_FILTER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_SETTINGS_DROP_FILTER_VIEW]
    }`,
  ),

  [PageMap.TRACES_SETTINGS_SCRUB_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_SETTINGS_SCRUB_RULES]
    }`,
  ),

  [PageMap.TRACES_SETTINGS_RECORDING_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_SETTINGS_RECORDING_RULES]
    }`,
  ),

  [PageMap.TRACES_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_AI_INSIGHTS]
    }`,
  ),

  [PageMap.TRACES_AI_INSIGHT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_AI_INSIGHT_VIEW]
    }`,
  ),

  [PageMap.TRACES_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_AI_LOGS]
    }`,
  ),

  [PageMap.TRACES_AI_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/traces/${
      TracesRoutePath[PageMap.TRACES_AI_SETTINGS]
    }`,
  ),

  // Profiles Product Routes
  [PageMap.PROFILES_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/*`,
  ),

  [PageMap.PROFILES]: new Route(`/dashboard/${RouteParams.ProjectID}/profiles`),

  [PageMap.PROFILES_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILES_INSIGHTS]
    }`,
  ),

  [PageMap.PROFILE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILE_VIEW]
    }`,
  ),

  [PageMap.PROFILES_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILES_DOCUMENTATION]
    }`,
  ),

  [PageMap.PROFILES_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILES_AI_INSIGHTS]
    }`,
  ),

  [PageMap.PROFILES_AI_INSIGHT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILES_AI_INSIGHT_VIEW]
    }`,
  ),

  [PageMap.PROFILES_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILES_AI_LOGS]
    }`,
  ),

  [PageMap.PROFILES_AI_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/profiles/${
      ProfilesRoutePath[PageMap.PROFILES_AI_SETTINGS]
    }`,
  ),

  // User Settings Routes
  [PageMap.USER_SETTINGS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/*`,
  ),

  [PageMap.USER_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS]
    }`,
  ),

  [PageMap.USER_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS]
    }`,
  ),

  [PageMap.USER_SETTINGS_NOTIFICATION_METHODS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_NOTIFICATION_METHODS]
    }`,
  ),

  [PageMap.USER_SETTINGS_ON_CALL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_ON_CALL_RULES]
    }`,
  ),

  [PageMap.USER_SETTINGS_SLACK_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_SLACK_INTEGRATION]
    }`,
  ),

  [PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION]
    }`,
  ),

  [PageMap.USER_SETTINGS_MATTERMOST_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_MATTERMOST_INTEGRATION]
    }`,
  ),

  [PageMap.USER_SETTINGS_MATRIX_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_MATRIX_INTEGRATION]
    }`,
  ),

  [PageMap.USER_SETTINGS_ON_CALL_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_ON_CALL_LOGS]
    }`,
  ),

  [PageMap.USER_SETTINGS_ON_CALL_LOGS_TIMELINE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_ON_CALL_LOGS_TIMELINE]
    }`,
  ),

  [PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS]
    }`,
  ),

  [PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED]
    }`,
  ),

  [PageMap.USER_SETTINGS_EMAIL_PREFERENCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_EMAIL_PREFERENCES]
    }`,
  ),

  /*
   * Declared LAST in this block on purpose: the breadcrumb resolver falls
   * back to the first non-splat route under a prefix as that section's
   * landing page. The "User Settings" crumb on every page here points at
   * User Settings' own address (USER_SETTINGS, an ancestor of every page
   * under it), which opens the first page by what is left to set up (#7039).
   */
  [PageMap.USER_SETTINGS_SETUP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_SETUP]
    }`,
  ),

  [PageMap.USER_SETTINGS_ONBOARDING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/user-settings/${
      UserSettingsRoutePath[PageMap.USER_SETTINGS_ONBOARDING]
    }`,
  ),

  // Users Routes (top-level)
  [PageMap.USERS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/*`,
  ),

  [PageMap.USERS]: new Route(`/dashboard/${RouteParams.ProjectID}/users`),

  [PageMap.USER_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.USER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW]
    }`,
  ),

  [PageMap.USER_VIEW_TEAMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_TEAMS]
    }`,
  ),

  [PageMap.USER_VIEW_EFFECTIVE_PERMISSIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_EFFECTIVE_PERMISSIONS]
    }`,
  ),

  [PageMap.USER_VIEW_NOTIFICATION_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_NOTIFICATION_RULES]
    }`,
  ),

  [PageMap.USER_VIEW_ON_CALL_READINESS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_ON_CALL_READINESS]
    }`,
  ),

  [PageMap.USER_VIEW_NOTIFICATION_METHODS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_NOTIFICATION_METHODS]
    }`,
  ),

  [PageMap.USER_VIEW_ON_CALL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_ON_CALL_RULES]
    }`,
  ),

  [PageMap.USER_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.USER_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/users/${
      UsersRoutePath[PageMap.USER_VIEW_DELETE]
    }`,
  ),

  // Teams Routes (top-level)
  [PageMap.TEAMS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/*`,
  ),

  [PageMap.TEAMS]: new Route(`/dashboard/${RouteParams.ProjectID}/teams`),

  [PageMap.TEAM_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.TEAM_ROLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_ROLES]
    }`,
  ),

  [PageMap.TEAM_ROLE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_ROLE_VIEW]
    }`,
  ),

  [PageMap.TEAM_ROLE_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_ROLE_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.TEAM_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW]
    }`,
  ),

  [PageMap.TEAM_VIEW_MEMBERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_MEMBERS]
    }`,
  ),

  [PageMap.TEAM_VIEW_PERMISSIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_PERMISSIONS]
    }`,
  ),

  [PageMap.TEAM_VIEW_EFFECTIVE_PERMISSIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_EFFECTIVE_PERMISSIONS]
    }`,
  ),

  [PageMap.TEAM_VIEW_COMPLIANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_COMPLIANCE]
    }`,
  ),

  [PageMap.TEAM_VIEW_ON_CALL_SCHEDULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_ON_CALL_SCHEDULES]
    }`,
  ),

  [PageMap.TEAM_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.TEAM_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.TEAM_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/teams/${
      TeamsRoutePath[PageMap.TEAM_VIEW_DELETE]
    }`,
  ),

  // Settings Routes
  [PageMap.SETTINGS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/*`,
  ),

  [PageMap.SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/`,
  ),
  [PageMap.SETTINGS_DANGERZONE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_DANGERZONE]
    }`,
  ),

  [PageMap.SETTINGS_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AUDIT_LOGS]
    }`,
  ),

  [PageMap.SETTINGS_AUDIT_LOGS_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AUDIT_LOGS_SETTINGS]
    }`,
  ),

  [PageMap.SETTINGS_AUDIT_LOGS_EXPORT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AUDIT_LOGS_EXPORT]
    }`,
  ),

  [PageMap.SETTINGS_NOTIFICATION_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_NOTIFICATION_SETTINGS]
    }`,
  ),

  [PageMap.SETTINGS_NOTIFICATION_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_NOTIFICATION_LOGS]
    }`,
  ),

  [PageMap.SETTINGS_MOBILE_APPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_MOBILE_APPS]
    }`,
  ),

  [PageMap.SETTINGS_AI_FEATURES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_FEATURES]
    }`,
  ),

  [PageMap.SETTINGS_AI_LLM_PROVIDERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_LLM_PROVIDERS]
    }`,
  ),

  [PageMap.SETTINGS_AI_LLM_PROVIDER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_LLM_PROVIDER_VIEW]
    }`,
  ),

  [PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS]
    }`,
  ),

  [PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVER_VIEW]
    }`,
  ),

  [PageMap.SETTINGS_AI_CREDITS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_CREDITS]
    }`,
  ),

  [PageMap.SETTINGS_AI_RESULTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_RESULTS]
    }`,
  ),

  [PageMap.SETTINGS_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_AI_LOGS]
    }`,
  ),

  [PageMap.SETTINGS_MCP_SERVER]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_MCP_SERVER]
    }`,
  ),

  [PageMap.SETTINGS_APIKEYS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_APIKEYS]
    }`,
  ),

  [PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS]
    }`,
  ),

  [PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW]
    }`,
  ),

  [PageMap.SETTINGS_TELEMETRY_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_TELEMETRY_SETTINGS]
    }`,
  ),

  [PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES]
    }`,
  ),

  [PageMap.SETTINGS_APIKEY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_APIKEY_VIEW]
    }`,
  ),

  [PageMap.SETTINGS_SLACK_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_SLACK_INTEGRATION]
    }`,
  ),

  [PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION]
    }`,
  ),

  [PageMap.SETTINGS_MATTERMOST_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_MATTERMOST_INTEGRATION]
    }`,
  ),

  [PageMap.SETTINGS_MATRIX_INTEGRATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_MATRIX_INTEGRATION]
    }`,
  ),

  [PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES]
    }`,
  ),

  [PageMap.SETTINGS_VIDEO_CALLS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_VIDEO_CALLS]
    }`,
  ),

  [PageMap.SETTINGS_DOMAINS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_DOMAINS]
    }`,
  ),

  [PageMap.SETTINGS_SSO]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_SSO]
    }`,
  ),

  [PageMap.SETTINGS_SCIM]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_SCIM]
    }`,
  ),

  [PageMap.SETTINGS_BILLING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_BILLING]
    }`,
  ),

  [PageMap.SETTINGS_BILLING_INVOICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_BILLING_INVOICES]
    }`,
  ),

  [PageMap.SETTINGS_USAGE_HISTORY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_USAGE_HISTORY]
    }`,
  ),

  // labels.
  [PageMap.SETTINGS_LABELS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_LABELS]
    }`,
  ),

  [PageMap.SETTINGS_PRODUCTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_PRODUCTS]
    }`,
  ),

  [PageMap.SETTINGS_CONNECT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_CONNECT]
    }`,
  ),

  [PageMap.SETTINGS_MEMBER_ONBOARDING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_MEMBER_ONBOARDING]
    }`,
  ),

  [PageMap.SETTINGS_IMPORT_FROM_TOOL]: new Route(
    `/dashboard/${RouteParams.ProjectID}/settings/${
      SettingsRoutePath[PageMap.SETTINGS_IMPORT_FROM_TOOL]
    }`,
  ),

  // workflows.
  [PageMap.WORKFLOWS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/*`,
  ),
  [PageMap.WORKFLOWS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows`,
  ),

  [PageMap.WORKFLOWS_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_LOGS]
    }`,
  ),

  [PageMap.WORKFLOWS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_ARCHIVED]
    }`,
  ),

  [PageMap.WORKFLOWS_VARIABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_VARIABLES]
    }`,
  ),

  [PageMap.WORKFLOWS_VARIABLE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_VARIABLE_VIEW]
    }`,
  ),

  [PageMap.WORKFLOW_VARIABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_VARIABLES]
    }`,
  ),

  [PageMap.WORKFLOW_VARIABLE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_VARIABLE_VIEW]
    }`,
  ),

  [PageMap.WORKFLOW_BUILDER]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_BUILDER]
    }`,
  ),

  [PageMap.WORKFLOW_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_VIEW]
    }`,
  ),

  [PageMap.WORKFLOW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_LOGS]
    }`,
  ),

  [PageMap.WORKFLOW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_DELETE]
    }`,
  ),

  [PageMap.WORKFLOW_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.WORKFLOW_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_VIEW_OWNERS]
    }`,
  ),

  [PageMap.WORKFLOW_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOW_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.WORKFLOWS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.WORKFLOWS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),

  [PageMap.WORKFLOWS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.WORKFLOWS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/workflows/${
      WorkflowRoutePath[PageMap.WORKFLOWS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  // forms.
  [PageMap.FORMS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/*`,
  ),
  [PageMap.FORMS]: new Route(`/dashboard/${RouteParams.ProjectID}/forms`),
  [PageMap.FORMS_SUBMISSIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORMS_SUBMISSIONS]
    }`,
  ),
  [PageMap.FORM_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW]
    }`,
  ),
  [PageMap.FORM_VIEW_TEMPLATES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_TEMPLATES]
    }`,
  ),
  [PageMap.FORM_VIEW_ON_SUBMIT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_ON_SUBMIT]
    }`,
  ),
  [PageMap.FORM_VIEW_SHARE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_SHARE]
    }`,
  ),
  [PageMap.FORM_VIEW_CUSTOM_DOMAINS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_CUSTOM_DOMAINS]
    }`,
  ),
  [PageMap.FORM_VIEW_PRIVATE_USERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_PRIVATE_USERS]
    }`,
  ),
  [PageMap.FORM_VIEW_SINGLE_SIGN_ON]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_SINGLE_SIGN_ON]
    }`,
  ),
  [PageMap.FORM_VIEW_SUBMISSIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_SUBMISSIONS]
    }`,
  ),
  [PageMap.FORM_VIEW_DUPLICATE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_DUPLICATE]
    }`,
  ),
  [PageMap.FORM_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.FORM_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/forms/${
      FormsRoutePath[PageMap.FORM_VIEW_DELETE]
    }`,
  ),

  // runbooks.
  [PageMap.RUNBOOKS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/*`,
  ),
  [PageMap.RUNBOOKS]: new Route(`/dashboard/${RouteParams.ProjectID}/runbooks`),
  [PageMap.RUNBOOKS_EXECUTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_EXECUTIONS]
    }`,
  ),
  [PageMap.RUNBOOKS_VARIABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_VARIABLES]
    }`,
  ),
  [PageMap.RUNBOOKS_RUNNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_RUNNERS]
    }`,
  ),
  [PageMap.RUNBOOKS_RUNNER_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_RUNNER_VIEW]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_STEPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_STEPS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_EXECUTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_EXECUTIONS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_EXECUTION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_EXECUTION]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_TRIGGERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_TRIGGERS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_OWNERS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_AUDIT_LOGS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_SETTINGS]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_VARIABLES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_VARIABLES]
    }`,
  ),
  [PageMap.RUNBOOK_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOK_VIEW_DELETE]
    }`,
  ),
  [PageMap.RUNBOOKS_SETTINGS_OWNER_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_SETTINGS_OWNER_RULES]
    }`,
  ),

  [PageMap.RUNBOOKS_SETTINGS_OWNER_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_SETTINGS_OWNER_RULE_VIEW]
    }`,
  ),
  [PageMap.RUNBOOKS_SETTINGS_LABEL_RULES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_SETTINGS_LABEL_RULES]
    }`,
  ),

  [PageMap.RUNBOOKS_SETTINGS_RULES_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_SETTINGS_RULES_AUDIT_LOGS]
    }`,
  ),

  [PageMap.RUNBOOKS_SETTINGS_LABEL_RULE_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/runbooks/${
      RunbookRoutePath[PageMap.RUNBOOKS_SETTINGS_LABEL_RULE_VIEW]
    }`,
  ),

  // logout.
  [PageMap.LOGOUT]: new Route(`/dashboard/logout`),

  [PageMap.MONITOR_GROUPS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/*`,
  ),

  [PageMap.MONITOR_GROUPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups`,
  ),

  [PageMap.MONITOR_GROUP_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW]
    }`,
  ),

  [PageMap.MONITOR_GROUP_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW_DELETE]
    }`,
  ),

  [PageMap.MONITOR_GROUP_VIEW_MONITORS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW_MONITORS]
    }`,
  ),

  [PageMap.MONITOR_GROUP_VIEW_OWNERS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW_OWNERS]
    }`,
  ),

  [PageMap.MONITOR_GROUP_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.MONITOR_GROUP_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.MONITOR_GROUP_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/monitor-groups/${
      MonitorGroupRoutePath[PageMap.MONITOR_GROUP_VIEW_ALERTS]
    }`,
  ),

  // AI Insights section (proactive telemetry findings)
  [PageMap.AI_INSIGHTS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/insights/*`,
  ),

  [PageMap.AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/insights`,
  ),

  [PageMap.AI_INSIGHT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/insights/${
      AIInsightsRoutePath[PageMap.AI_INSIGHT_VIEW]
    }`,
  ),

  [PageMap.AI_INSIGHTS_CLOSED_LOOP]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/insights/${
      AIInsightsRoutePath[PageMap.AI_INSIGHTS_CLOSED_LOOP]
    }`,
  ),

  [PageMap.AI_INSIGHTS_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/insights/${
      AIInsightsRoutePath[PageMap.AI_INSIGHTS_SETTINGS]
    }`,
  ),

  // Exceptions (standalone menu item)
  [PageMap.EXCEPTIONS_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/*`,
  ),

  [PageMap.EXCEPTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS]
    }`,
  ),

  [PageMap.LLM_ROOT]: new Route(`/dashboard/${RouteParams.ProjectID}/llm/*`),

  [PageMap.AI_COPILOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/chat`,
  ),

  [PageMap.AI_COPILOT_CONVERSATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/ai/chat/${RouteParams.ModelID}`,
  ),

  [PageMap.LLM]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${LlmRoutePath[PageMap.LLM]}`,
  ),

  [PageMap.LLM_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${
      LlmRoutePath[PageMap.LLM_OVERVIEW]
    }`,
  ),

  [PageMap.LLM_CONVERSATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${
      LlmRoutePath[PageMap.LLM_CONVERSATIONS]
    }`,
  ),

  [PageMap.LLM_CONVERSATION_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${
      LlmRoutePath[PageMap.LLM_CONVERSATION_VIEW]
    }`,
  ),

  [PageMap.LLM_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${LlmRoutePath[PageMap.LLM_ALERTS]}`,
  ),

  [PageMap.LLM_USAGE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${LlmRoutePath[PageMap.LLM_USAGE]}`,
  ),

  [PageMap.LLM_CALLS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${LlmRoutePath[PageMap.LLM_CALLS]}`,
  ),

  [PageMap.LLM_BUDGETS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${
      LlmRoutePath[PageMap.LLM_BUDGETS]
    }`,
  ),

  [PageMap.LLM_PRICING]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${
      LlmRoutePath[PageMap.LLM_PRICING]
    }`,
  ),

  [PageMap.LLM_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${
      LlmRoutePath[PageMap.LLM_DOCUMENTATION]
    }`,
  ),

  [PageMap.LLM_CONNECT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/llm/${LlmRoutePath[PageMap.LLM_CONNECT]}`,
  ),

  [PageMap.INVENTORY_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/*`,
  ),

  [PageMap.INVENTORY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY]
    }`,
  ),

  [PageMap.INVENTORY_ITEMS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_ITEMS]
    }`,
  ),

  [PageMap.INVENTORY_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_DOCUMENTATION]
    }`,
  ),

  /*
   * The prefix ModelTable appends a row's id to. It must be the view route
   * with the `:modelId` segment removed, or "View" lands on a 404.
   */
  [PageMap.INVENTORY_VIEW_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/item`,
  ),

  [PageMap.INVENTORY_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_RELATIONSHIPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_RELATIONSHIPS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_LOGS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_TRACES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_TRACES]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_METRICS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_METRICS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_PROFILES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_PROFILES]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_EXCEPTIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_EXCEPTIONS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_TELEMETRY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_TELEMETRY]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_DELETE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_DELETE]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_INCIDENTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_INCIDENTS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_ALERTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_ALERTS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_SCHEDULED_MAINTENANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_SCHEDULED_MAINTENANCE]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.INVENTORY_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.INVENTORY_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_ARCHIVED]
    }`,
  ),

  [PageMap.INVENTORY_MANAGED_DEVICES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_MANAGED_DEVICES]
    }`,
  ),

  [PageMap.INVENTORY_FLEET]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_FLEET]
    }`,
  ),

  [PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[
        PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS
      ]
    }`,
  ),

  [PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/inventory/${
      InventoryRoutePath[PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS]
    }`,
  ),

  [PageMap.TOPOLOGY_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/topology/*`,
  ),

  [PageMap.TOPOLOGY]: new Route(
    `/dashboard/${RouteParams.ProjectID}/topology/${
      TopologyRoutePath[PageMap.TOPOLOGY]
    }`,
  ),

  [PageMap.EXCEPTIONS_OVERVIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_OVERVIEW]
    }`,
  ),

  [PageMap.EXCEPTIONS_UNRESOLVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_UNRESOLVED]
    }`,
  ),

  [PageMap.EXCEPTIONS_RESOLVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_RESOLVED]
    }`,
  ),

  [PageMap.EXCEPTIONS_ARCHIVED]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_ARCHIVED]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_ROOT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions`,
  ),

  [PageMap.EXCEPTIONS_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_STACK_TRACE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_STACK_TRACE]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_OCCURRENCES]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_OCCURRENCES]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_CONTEXT]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_CONTEXT]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_LOGS]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_AI_ASSISTANCE]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_AI_ASSISTANCE]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_SETTINGS]
    }`,
  ),

  [PageMap.EXCEPTIONS_VIEW_AUDIT_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_VIEW_AUDIT_LOGS]
    }`,
  ),

  [PageMap.EXCEPTIONS_DOCUMENTATION]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_DOCUMENTATION]
    }`,
  ),

  [PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS]
    }`,
  ),

  [PageMap.EXCEPTIONS_AI_INSIGHTS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_INSIGHTS]
    }`,
  ),

  [PageMap.EXCEPTIONS_AI_INSIGHT_VIEW]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_INSIGHT_VIEW]
    }`,
  ),

  [PageMap.EXCEPTIONS_AI_LOGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_LOGS]
    }`,
  ),

  [PageMap.EXCEPTIONS_AI_SETTINGS]: new Route(
    `/dashboard/${RouteParams.ProjectID}/exceptions/${
      ExceptionsRoutePath[PageMap.EXCEPTIONS_AI_SETTINGS]
    }`,
  ),
};

/*
 * The Developer pages (Terraform, Crossplane, API, CLI, AI Assistants) of every resource:
 * three under each registered list page and three under each view page,
 * generated from Components/DeveloperDocs/DeveloperDocsPages.ts instead
 * of being written out here a hundred and more times. Their keys are
 * `<parent page>_DEVELOPER_<page>`, e.g. WORKFLOW_VIEW_DEVELOPER_TERRAFORM.
 */
Object.assign(RouteMap, getDeveloperDocsRouteMapEntries(RouteMap));

export class RouteUtil {
  public static isGlobalRoute(route: Route): boolean {
    if (
      route.toString() ===
        RouteMap[PageMap.USER_PROFILE_OVERVIEW]?.toString() ||
      route.toString() ===
        RouteMap[PageMap.USER_PROFILE_PASSWORD]?.toString() ||
      route.toString() === RouteMap[PageMap.USER_PROFILE_PICTURE]?.toString() ||
      route.toString() === RouteMap[PageMap.USER_PASSKEYS]?.toString() ||
      route.toString() === RouteMap[PageMap.USER_TWO_FACTOR_AUTH]?.toString() ||
      route.toString() === RouteMap[PageMap.USER_ACTIVE_SESSIONS]?.toString() ||
      route.toString() === RouteMap[PageMap.USER_PROFILE_DELETE]?.toString() ||
      route.toString() === RouteMap[PageMap.PROJECT_INVITATIONS]?.toString() ||
      route.toString() === RouteMap[PageMap.ACTIVE_INCIDENTS]?.toString() ||
      route.toString() === RouteMap[PageMap.ACTIVE_ALERTS]?.toString() ||
      route.toString() ===
        RouteMap[PageMap.ACTIVE_ALERT_EPISODES]?.toString() ||
      route.toString() ===
        RouteMap[PageMap.ACTIVE_INCIDENT_EPISODES]?.toString()
    ) {
      return true;
    }
    return false;
  }

  public static populateRouteParams(
    route: Route,
    props?: {
      modelId?: ObjectID | string | undefined;
      subModelId?: ObjectID | string | undefined;
      /*
       * The project the record is in, when it need not be the open one: a
       * list across projects (Active Incidents) links each row into its
       * own project. Left out, the open project.
       */
      projectId?: ObjectID | string | undefined;
    },
  ): Route {
    // populate projectid
    const projectId: ObjectID | string | null =
      props?.projectId || ProjectUtil.getCurrentProjectId();
    const tempRoute: Route = new Route(route.toString());

    if (projectId) {
      route = tempRoute.addRouteParam(
        RouteParams.ProjectID,
        projectId.toString(),
      );
    }

    if (props && props.modelId) {
      route = tempRoute.addRouteParam(
        RouteParams.ModelID,
        props.modelId.toString(),
      );
    }

    if (props && props.subModelId) {
      route = tempRoute.addRouteParam(
        RouteParams.SubModelID,
        props.subModelId.toString(),
      );
    }

    return tempRoute;
  }

  /*
   * The route with a query string after it, for a link that opens a page a
   * particular way: the On-Call Rules page on its alerts tab is
   * `.../on-call-rules?type=alerts`. Values are encoded. A query the route
   * already has is kept, and a parameter of the same name is replaced. No
   * query, or an empty one, leaves the route as it was.
   */
  public static addQuery(
    route: Route,
    query?: Dictionary<string> | undefined,
  ): Route {
    if (!query || Object.keys(query).length === 0) {
      return route;
    }

    const routeString: string = route.toString();
    const queryStart: number = routeString.indexOf("?");

    const params: URLSearchParams = new URLSearchParams(
      queryStart === -1 ? "" : routeString.substring(queryStart + 1),
    );

    for (const name of Object.keys(query)) {
      params.set(name, query[name] as string);
    }

    const path: string =
      queryStart === -1 ? routeString : routeString.substring(0, queryStart);

    return new Route(`${path}?${params.toString()}`);
  }

  /*
   * A page's address in the current project - for a model's page, the
   * model's - opened the way `query` says: the On-Call Rules page on its
   * alerts tab, for example.
   */
  public static getPageRoute(
    pageMap: string,
    options?: {
      modelId?: ObjectID | string | undefined;
      query?: Dictionary<string> | undefined;
    },
  ): Route {
    return RouteUtil.addQuery(
      RouteUtil.populateRouteParams(
        RouteMap[pageMap] as Route,
        options?.modelId ? { modelId: options.modelId } : undefined,
      ),
      options?.query,
    );
  }

  public static getRoutes(): Array<{ path: string }> {
    return Object.values(RouteMap).map((route: Route) => {
      return {
        path: route.toString(),
      };
    });
  }

  public static getRouteString(key: string): string {
    return RouteMap[key]?.toString() || "";
  }

  public static getLastPath(path: string): string {
    const paths: string[] = path.split("/");
    return paths[paths.length - 1] || "";
  }

  public static getLastPathForKey(key: string, count: number = 1): string {
    const routePath: string = RouteMap[key]?.toString() || "";
    const paths: string[] = routePath.split("/");
    if (count === 1) {
      return paths[paths.length - 1] || "";
    }
    return paths.splice(paths.length - count, count).join("/");
  }
}

export default RouteMap;
