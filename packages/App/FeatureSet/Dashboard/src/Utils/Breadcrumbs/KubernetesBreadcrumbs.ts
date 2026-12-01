import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getKubernetesBreadcrumbs(
  path: string,
): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTERS, [
      "Project",
      "Kubernetes",
      "Clusters",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_COSTS, [
      "Project",
      "Kubernetes",
      "Costs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_COMPLIANCE, [
      "Project",
      "Kubernetes",
      "Compliance",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_ARCHIVED, [
      "Project",
      "Kubernetes",
      "Archived",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_SETTINGS_OWNER_RULES, [
      "Project",
      "Kubernetes",
      "Settings",
      "Owner Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_SETTINGS_OWNER_RULE_VIEW,
      ["Project", "Kubernetes", "Settings", "Owner Rules", "View Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_SETTINGS_LABEL_RULES, [
      "Project",
      "Kubernetes",
      "Settings",
      "Label Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_SETTINGS_RULES_AUDIT_LOGS,
      ["Project", "Kubernetes", "Settings", "Rule Audit Logs"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_SETTINGS_LABEL_RULE_VIEW,
      ["Project", "Kubernetes", "Settings", "Label Rules", "View Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW, [
      "Project",
      "Kubernetes",
      "View Cluster",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_COSTS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Costs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_TOPOLOGY, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Topology",
    ]),
    /*
     * The AI section. ":id/ai" itself only redirects to the AI agent page;
     * its crumb stays so an old link still shows a trail while it does.
     */
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_AI, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "AI",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_AI_INSIGHTS,
      ["Project", "Kubernetes", "View Cluster", "AI", "Insights"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_AI_LOGS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "AI",
      "Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_AI_AGENT, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "AI",
      "AI agent",
    ]),
    // The cluster's resource-usage charts (formerly "Insights" in the menu).
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_INSIGHTS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Resource Usage",
    ]),

    // Namespaces
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACES,
      ["Project", "Kubernetes", "View Cluster", "Namespaces"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_NAMESPACE_DETAIL,
      [
        "Project",
        "Kubernetes",
        "View Cluster",
        "Namespaces",
        "Namespace Detail",
      ],
    ),

    // Pods
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_PODS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Pods",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_POD_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "Pods", "Pod Detail"],
    ),

    // Deployments
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTS,
      ["Project", "Kubernetes", "View Cluster", "Deployments"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENT_DETAIL,
      [
        "Project",
        "Kubernetes",
        "View Cluster",
        "Deployments",
        "Deployment Detail",
      ],
    ),

    // StatefulSets
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSETS,
      ["Project", "Kubernetes", "View Cluster", "StatefulSets"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_STATEFULSET_DETAIL,
      [
        "Project",
        "Kubernetes",
        "View Cluster",
        "StatefulSets",
        "StatefulSet Detail",
      ],
    ),

    // DaemonSets
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSETS,
      ["Project", "Kubernetes", "View Cluster", "DaemonSets"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DAEMONSET_DETAIL,
      [
        "Project",
        "Kubernetes",
        "View Cluster",
        "DaemonSets",
        "DaemonSet Detail",
      ],
    ),

    // Jobs
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_JOBS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Jobs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_JOB_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "Jobs", "Job Detail"],
    ),

    // CronJobs
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOBS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "CronJobs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_CRONJOB_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "CronJobs", "CronJob Detail"],
    ),

    // Nodes
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_NODES, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Nodes",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_NODE_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "Nodes", "Node Detail"],
    ),

    // Storage
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_PVCS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "PVCs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_PVC_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "PVCs", "PVC Detail"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_PVS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "PVs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_PV_DETAIL, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "PVs",
      "PV Detail",
    ]),

    // Containers
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINERS,
      ["Project", "Kubernetes", "View Cluster", "Containers"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_CONTAINER_DETAIL,
      [
        "Project",
        "Kubernetes",
        "View Cluster",
        "Containers",
        "Container Detail",
      ],
    ),

    // Scaling
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_HPAS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "HPAs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_HPA_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "HPAs", "HPA Detail"],
    ),
    // OpenShift: DeploymentConfigs, Routes, and the Services they point at
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIGS,
      ["Project", "Kubernetes", "View Cluster", "DeploymentConfigs"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DEPLOYMENTCONFIG_DETAIL,
      [
        "Project",
        "Kubernetes",
        "View Cluster",
        "DeploymentConfigs",
        "DeploymentConfig Detail",
      ],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_ROUTES, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Routes",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_ROUTE_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "Routes", "Route Detail"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_SERVICES, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Services",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "Services", "Service Detail"],
    ),

    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_VPAS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "VPAs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_VPA_DETAIL,
      ["Project", "Kubernetes", "View Cluster", "VPAs", "VPA Detail"],
    ),

    // Telemetry
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_METRICS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Metrics",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_TRACES, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Traces",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_LOGS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_PROFILES, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Profiles",
    ]),

    // Observability
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_EVENTS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Events",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_SECURITY_EVENTS,
      ["Project", "Kubernetes", "View Cluster", "Security Events"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DATA_SECURITY,
      ["Project", "Kubernetes", "View Cluster", "Data Security"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_COMPLIANCE,
      ["Project", "Kubernetes", "View Cluster", "Compliance"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_RECOMMENDATIONS,
      ["Project", "Kubernetes", "View Cluster", "Recommendations"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_CONTROL_PLANE,
      ["Project", "Kubernetes", "View Cluster", "Control Plane"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_SERVICE_MESH,
      ["Project", "Kubernetes", "View Cluster", "Service Mesh"],
    ),

    // Activity
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_INCIDENTS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_ALERTS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_SCHEDULED_MAINTENANCE,
      ["Project", "Kubernetes", "View Cluster", "Scheduled Maintenance"],
    ),

    // Advanced
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_OWNERS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_FEED, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Feed",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_AUDIT_LOGS,
      ["Project", "Kubernetes", "View Cluster", "Audit Logs"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_DELETE, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Delete Cluster",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_CLUSTER_VIEW_SETTINGS, [
      "Project",
      "Kubernetes",
      "View Cluster",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.KUBERNETES_CLUSTER_VIEW_DOCUMENTATION,
      ["Project", "Kubernetes", "View Cluster", "Documentation"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.KUBERNETES_DOCUMENTATION, [
      "Project",
      "Kubernetes",
      "Documentation",
    ]),
  };
  return breadcrumpLinksMap[path];
}
