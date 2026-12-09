import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getAlertsBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS, ["Project", "Alerts"]),
    ...BuildBreadcrumbLinksByTitles(PageMap.UNRESOLVED_ALERTS, [
      "Project",
      "Alerts",
      "Active Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK, [
      "Project",
      "Alerts",
      "Slack Connection",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      ["Project", "Alerts", "Microsoft Teams Connection"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST,
      ["Project", "Alerts", "Mattermost"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX,
      ["Project", "Alerts", "Matrix"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_WORKSPACE_CONNECTIONS, [
      "Project",
      "Alerts",
      "Workspace",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW, [
      "Project",
      "Alerts",
      "View Alert",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_STATE_TIMELINE, [
      "Project",
      "Alerts",
      "View Alert",
      "State Timeline",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_OWNERS, [
      "Project",
      "Alerts",
      "View Alert",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS,
      ["Project", "Alerts", "View Alert", "On-Call Executions"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_INTERNAL_NOTE, [
      "Project",
      "Alerts",
      "View Alert",
      "Private Notes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_CUSTOM_FIELDS, [
      "Project",
      "Alerts",
      "View Alert",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_DELETE, [
      "Project",
      "Alerts",
      "View Alert",
      "Delete Alert",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_ROOT_CAUSE, [
      "Project",
      "Alerts",
      "View Alert",
      "Root Cause",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_REMEDIATION, [
      "Project",
      "Alerts",
      "View Alert",
      "Remediation",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_DESCRIPTION, [
      "Project",
      "Alerts",
      "View Alert",
      "Description",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_CREATE, [
      "Project",
      "Alerts",
      "Create Alert",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_NOTIFICATION_LOGS, [
      "Project",
      "Alerts",
      "View Alert",
      "Notification Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_AI_LOGS, [
      "Project",
      "Alerts",
      "View Alert",
      "AI Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_SETTINGS, [
      "Project",
      "Alerts",
      "View Alert",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_RUNBOOKS, [
      "Project",
      "Alerts",
      "View Alert",
      "Runbooks",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_AUDIT_LOGS, [
      "Project",
      "Alerts",
      "View Alert",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_VIEW_INCIDENTS, [
      "Project",
      "Alerts",
      "View Alert",
      "Linked Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_CREATE, [
      "Project",
      "Alerts",
      "Episodes",
      "Create Episode",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_REMEDIATION, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Remediation",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_AUDIT_LOGS, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Audit Logs",
    ]),

    // Alert Settings (Product-level)
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_NUMBERING, [
      "Project",
      "Alerts",
      "Settings",
      "Numbering",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_RETENTION, [
      "Project",
      "Alerts",
      "Settings",
      "Data Retention",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_LIFECYCLE, [
      "Project",
      "Alerts",
      "Settings",
      "States & Severities",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS,
      ["Project", "Alerts", "Settings", "Templates & Fields"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_STATE, [
      "Project",
      "Alerts",
      "Settings",
      "Alert State",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_SEVERITY, [
      "Project",
      "Alerts",
      "Settings",
      "Alert Severity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES, [
      "Project",
      "Alerts",
      "Settings",
      "Note Templates",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW,
      ["Project", "Alerts", "Settings", "Note Templates", "View Template"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS, [
      "Project",
      "Alerts",
      "Settings",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_MEASUREMENTS, [
      "Project",
      "Alerts",
      "Settings",
      "Measurements",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP,
      ["Project", "Alerts", "Settings", "Episode Membership"],
    ),

    /*
     * The trail names the side-menu section a page actually lives in —
     * otherwise the header says "Settings" while the menu highlights "AI".
     * The AI settings and the auto-remediation rules are pages of the AI
     * section.
     */
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_AI_INSIGHTS, [
      "Project",
      "Alerts",
      "AI",
      "Insights",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_AI_LOGS, [
      "Project",
      "Alerts",
      "AI",
      "Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_AI, [
      "Project",
      "Alerts",
      "AI",
      "Settings",
    ]),

    // Alert Rules
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_ALL_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "All Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_GROUPING_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Grouping Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_ON_CALL_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "On-Call Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_INCIDENT_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Incident Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_OWNER_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Owner Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW, [
      "Project",
      "Alerts",
      "Rules",
      "Owner Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW,
      ["Project", "Alerts", "Rules", "Owner Rules", "View Episode Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_RUNBOOK_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Runbook Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_PRIVACY_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Privacy Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_PRIVACY_RULE_VIEW, [
      "Project",
      "Alerts",
      "Rules",
      "Privacy Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW,
      ["Project", "Alerts", "Rules", "Privacy Rules", "View Episode Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_LABEL_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Label Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_LABEL_RULE_VIEW, [
      "Project",
      "Alerts",
      "Rules",
      "Label Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW,
      ["Project", "Alerts", "Rules", "Label Rules", "View Episode Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_REMINDER_RULES, [
      "Project",
      "Alerts",
      "Rules",
      "Reminder Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS, [
      "Project",
      "Alerts",
      "Rules",
      "Audit Logs",
    ]),

    // Episodes
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODES, [
      "Project",
      "Alerts",
      "Episodes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.UNRESOLVED_ALERT_EPISODES, [
      "Project",
      "Alerts",
      "Active Episodes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_DESCRIPTION, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Description",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_ROOT_CAUSE, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Root Cause",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_OWNERS, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_STATE_TIMELINE, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "State Timeline",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_ALERTS, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_INTERNAL_NOTE, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Private Notes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.ALERT_EPISODE_VIEW_DELETE, [
      "Project",
      "Alerts",
      "Episodes",
      "View Episode",
      "Delete Episode",
    ]),
  };
  return breadcrumpLinksMap[path];
}
