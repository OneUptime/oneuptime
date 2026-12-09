import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getIncidentsBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS, [
      "Project",
      "Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.UNRESOLVED_INCIDENTS, [
      "Project",
      "Incidents",
      "Active Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_POSTMORTEMS, [
      "Project",
      "Incidents",
      "Postmortems",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_ACTION_ITEMS, [
      "Project",
      "Incidents",
      "Action Items",
    ]),

    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK,
      ["Project", "Incidents", "Workspace Slack Connection"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      ["Project", "Incidents", "Workspace Microsoft Teams Connection"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST,
      ["Project", "Incidents", "Mattermost"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX,
      ["Project", "Incidents", "Matrix"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_WORKSPACE_CONNECTIONS, [
      "Project",
      "Incidents",
      "Workspace",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_CREATE, [
      "Project",
      "Incidents",
      "Declare New Incident",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW, [
      "Project",
      "Incidents",
      "View Incident",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_STATE_TIMELINE, [
      "Project",
      "Incidents",
      "View Incident",
      "State Timeline",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_REMEDIATION, [
      "Project",
      "Incidents",
      "View Incident",
      "Remediation",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_POSTMORTEM, [
      "Project",
      "Incidents",
      "View Incident",
      "Postmortem",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_ROOT_CAUSE, [
      "Project",
      "Incidents",
      "View Incident",
      "Root Cause",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_DESCRIPTION, [
      "Project",
      "Incidents",
      "View Incident",
      "Description",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_OWNERS, [
      "Project",
      "Incidents",
      "View Incident",
      "Owners",
    ]),

    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS,
      ["Project", "Incidents", "View Incident", "On-Call Executions"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_INTERNAL_NOTE, [
      "Project",
      "Incidents",
      "View Incident",
      "Private Notes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_PUBLIC_NOTE, [
      "Project",
      "Incidents",
      "View Incident",
      "Public Notes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_CUSTOM_FIELDS, [
      "Project",
      "Incidents",
      "View Incident",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_DELETE, [
      "Project",
      "Incidents",
      "View Incident",
      "Delete Incident",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_SETTINGS, [
      "Project",
      "Incidents",
      "View Incident",
      "Settings",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_ROLES, [
      "Project",
      "Incidents",
      "View Incident",
      "Roles",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS, [
      "Project",
      "Incidents",
      "View Incident",
      "Notification Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_AI_LOGS, [
      "Project",
      "Incidents",
      "View Incident",
      "AI Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_SLA, [
      "Project",
      "Incidents",
      "View Incident",
      "SLA",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_AUDIT_LOGS, [
      "Project",
      "Incidents",
      "View Incident",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_RUNBOOKS, [
      "Project",
      "Incidents",
      "View Incident",
      "Runbooks",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_VIEW_ALERTS, [
      "Project",
      "Incidents",
      "View Incident",
      "Linked Alerts",
    ]),

    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODES, [
      "Project",
      "Incidents",
      "Episodes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.UNRESOLVED_INCIDENT_EPISODES, [
      "Project",
      "Incidents",
      "Active Episodes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_CREATE, [
      "Project",
      "Incidents",
      "Episodes",
      "Create Episode",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_DELETE, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Delete Episode",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_DESCRIPTION, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Description",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_ROOT_CAUSE, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Root Cause",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_POSTMORTEM, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Postmortem",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_REMEDIATION, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Remediation",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_OWNERS, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENT_EPISODE_VIEW_STATE_TIMELINE,
      ["Project", "Incidents", "Episodes", "View Episode", "State Timeline"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENT_EPISODE_VIEW_INTERNAL_NOTE,
      ["Project", "Incidents", "Episodes", "View Episode", "Private Notes"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_PUBLIC_NOTE, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Public Notes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_MEMBERS, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Members",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_SETTINGS, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENT_EPISODE_VIEW_AUDIT_LOGS, [
      "Project",
      "Incidents",
      "Episodes",
      "View Episode",
      "Audit Logs",
    ]),

    // Incident Settings (Product-level)
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_ROLES, [
      "Project",
      "Incidents",
      "Settings",
      "Incident Roles",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_NUMBERING, [
      "Project",
      "Incidents",
      "Settings",
      "Numbering",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_RETENTION, [
      "Project",
      "Incidents",
      "Settings",
      "Data Retention",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_LIFECYCLE, [
      "Project",
      "Incidents",
      "Settings",
      "States & Severities",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES,
      ["Project", "Incidents", "Settings", "Templates & Notes"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW,
      ["Project", "Incidents", "Settings", "Fields & Workflow"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_STATE, [
      "Project",
      "Incidents",
      "Settings",
      "Incident State",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_SEVERITY, [
      "Project",
      "Incidents",
      "Settings",
      "Incident Severity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_TEMPLATES, [
      "Project",
      "Incidents",
      "Settings",
      "Incident Templates",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW, [
      "Project",
      "Incidents",
      "Settings",
      "Incident Templates",
      "View Template",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES, [
      "Project",
      "Incidents",
      "Settings",
      "Note Templates",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW,
      ["Project", "Incidents", "Settings", "Note Templates", "View Template"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES,
      ["Project", "Incidents", "Settings", "Postmortem Templates"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW,
      [
        "Project",
        "Incidents",
        "Settings",
        "Postmortem Templates",
        "View Template",
      ],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES,
      ["Project", "Incidents", "Settings", "Postmortem Statuses"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS, [
      "Project",
      "Incidents",
      "Settings",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_MEASUREMENTS, [
      "Project",
      "Incidents",
      "Settings",
      "Measurements",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS, [
      "Project",
      "Incidents",
      "Settings",
      "Linked Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL,
      ["Project", "Incidents", "Settings", "Public Note Approval"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS,
      ["Project", "Incidents", "Settings", "Subscriber Notifications"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP,
      ["Project", "Incidents", "Settings", "Episode Membership"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY, [
      "Project",
      "Incidents",
      "Settings",
      "On-Call Policy",
    ]),

    /*
     * The trail names the side-menu section a page actually lives in —
     * otherwise the header says "Settings" while the menu highlights "AI".
     * The AI settings and the auto-remediation rules are pages of the AI
     * section.
     */
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_AI_INSIGHTS, [
      "Project",
      "Incidents",
      "AI",
      "Insights",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_AI_LOGS, [
      "Project",
      "Incidents",
      "AI",
      "Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_AI, [
      "Project",
      "Incidents",
      "AI",
      "Settings",
    ]),

    // Incident Rules
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_ALL_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "All Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_GROUPING_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "Grouping Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "On-Call Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_OWNER_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "Owner Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_OWNER_RULE_VIEW,
      ["Project", "Incidents", "Rules", "Owner Rules", "View Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW,
      ["Project", "Incidents", "Rules", "Owner Rules", "View Episode Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "Runbook Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "Privacy Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_PRIVACY_RULE_VIEW,
      ["Project", "Incidents", "Rules", "Privacy Rules", "View Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW,
      ["Project", "Incidents", "Rules", "Privacy Rules", "View Episode Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_LABEL_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "Label Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_LABEL_RULE_VIEW,
      ["Project", "Incidents", "Rules", "Label Rules", "View Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW,
      ["Project", "Incidents", "Rules", "Label Rules", "View Episode Rule"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_SLA_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "SLA Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.INCIDENTS_SETTINGS_REMINDER_RULES, [
      "Project",
      "Incidents",
      "Rules",
      "Reminder Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS,
      ["Project", "Incidents", "Rules", "Audit Logs"],
    ),
  };
  return breadcrumpLinksMap[path];
}
