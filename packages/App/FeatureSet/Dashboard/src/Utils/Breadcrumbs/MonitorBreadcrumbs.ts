import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getMonitorBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS, ["Project", "Monitors"]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_INOPERATIONAL, [
      "Project",
      "Monitors",
      "Not Operational",
    ]),
    //slack connection
    ...BuildBreadcrumbLinksByTitles(
      PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK,
      ["Project", "Monitors", "Slack"],
    ),
    // ms teams connection
    ...BuildBreadcrumbLinksByTitles(
      PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      ["Project", "Monitors", "Microsoft Teams"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST,
      ["Project", "Monitors", "Mattermost"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX,
      ["Project", "Monitors", "Matrix"],
    ),
    // which chat workspaces are connected, and how to connect one
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_WORKSPACE_CONNECTIONS, [
      "Project",
      "Monitors",
      "Workspace",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_DISABLED, [
      "Project",
      "Monitors",
      "Disabled",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_ARCHIVED, [
      "Project",
      "Monitors",
      "Archived",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_CREATE, [
      "Project",
      "Monitors",
      "Create New Monitor",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_GUIDED_SETUP, [
      "Project",
      "Monitors",
      "Guided setup",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW, [
      "Project",
      "Monitors",
      "View Monitor",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_OWNERS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_CRITERIA, [
      "Project",
      "Monitors",
      "View Monitor",
      "Criteria",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_DEPENDENCIES, [
      "Project",
      "Monitors",
      "View Monitor",
      "Dependencies",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_METRICS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Metrics",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_STATUS_TIMELINE, [
      "Project",
      "Monitors",
      "View Monitor",
      "Status Timeline",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_SLOS, [
      "Project",
      "Monitors",
      "View Monitor",
      "SLOs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_INCIDENTS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_PROBES, [
      "Project",
      "Monitors",
      "View Monitor",
      "Probes & Interval",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_LOGS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Monitoring Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_CUSTOM_FIELDS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_SETTINGS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_DELETE, [
      "Project",
      "Monitors",
      "View Monitor",
      "Delete Monitor",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_NOTIFICATION_LOGS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Notification Logs",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_PROBE_DISCONNECTED, [
      "Project",
      "Monitors",
      "Probes Disconnected",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_PROBE_DISABLED, [
      "Project",
      "Monitors",
      "No Probe Enabled",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_ALERTS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_DOCUMENTATION, [
      "Project",
      "Monitors",
      "View Monitor",
      "Documentation",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITOR_VIEW_AUDIT_LOGS, [
      "Project",
      "Monitors",
      "View Monitor",
      "Audit Logs",
    ]),

    // Monitor Settings (Product-level)
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_TEMPLATES, [
      "Project",
      "Monitors",
      "Settings",
      "Templates",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW, [
      "Project",
      "Monitors",
      "Settings",
      "Templates",
      "View Template",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_OWNER_RULES, [
      "Project",
      "Monitors",
      "Rules",
      "Owner Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_OWNER_RULE_VIEW, [
      "Project",
      "Monitors",
      "Rules",
      "Owner Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_LABEL_RULES, [
      "Project",
      "Monitors",
      "Rules",
      "Label Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS,
      ["Project", "Monitors", "Rules", "Audit Logs"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_LABEL_RULE_VIEW, [
      "Project",
      "Monitors",
      "Rules",
      "Label Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS, [
      "Project",
      "Monitors",
      "Settings",
      "Monitor Status",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS, [
      "Project",
      "Monitors",
      "Settings",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_SECRETS, [
      "Project",
      "Monitors",
      "Settings",
      "Outbound Monitor Secrets",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS,
      ["Project", "Monitors", "Settings", "Inbound Webhook Secrets"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_PROBES, [
      "Project",
      "Monitors",
      "Settings",
      "Probes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.MONITORS_SETTINGS_PROBE_VIEW, [
      "Project",
      "Monitors",
      "Settings",
      "Probes",
      "View Probe",
    ]),
  };
  return breadcrumpLinksMap[path];
}
