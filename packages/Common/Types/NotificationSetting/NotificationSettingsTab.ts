import Dictionary from "../Dictionary";
import NotificationSettingEventType from "./NotificationSettingEventType";

/*
 * WHICH TAB OF USER SETTINGS > NOTIFICATION SETTINGS A LINK OPENS.
 *
 * User Settings > Notification Settings groups per-event notification switches
 * into seven tabs: Incidents, Alerts, Monitoring, Status Pages, Scheduled
 * Maintenance, On-Call and Security. Contextual links into this page — such as
 * "Choose how reminders reach you" on Calendar Feed, the setup checklist's
 * "Know when your on-call shift starts" step, the archive dialog's Security
 * Case Priority usage link, and the "Manage notification preferences" footer
 * in owner/shift notification emails — open the relevant tab via `?tab=<slug>`
 * instead of always landing on Incidents.
 *
 * The slug, never the tab's display name, is what addresses carry: tab names
 * are translated keys. The first tab (Incidents) is the bare address so every
 * tab has one canonical URL. Lives in Common so both the Dashboard and the
 * server's email builders share one source of truth.
 */

export const NOTIFICATION_SETTINGS_TAB_QUERY_PARAM: string = "tab";

export enum NotificationSettingsTab {
  Incidents = "incidents",
  Alerts = "alerts",
  Monitoring = "monitoring",
  StatusPages = "status-pages",
  ScheduledMaintenance = "scheduled-maintenance",
  OnCall = "on-call",
  Security = "security",
}

// In tab order. The first is the tab a bare address opens.
export const NOTIFICATION_SETTINGS_TABS: ReadonlyArray<NotificationSettingsTab> =
  [
    NotificationSettingsTab.Incidents,
    NotificationSettingsTab.Alerts,
    NotificationSettingsTab.Monitoring,
    NotificationSettingsTab.StatusPages,
    NotificationSettingsTab.ScheduledMaintenance,
    NotificationSettingsTab.OnCall,
    NotificationSettingsTab.Security,
  ];

export const DEFAULT_NOTIFICATION_SETTINGS_TAB: NotificationSettingsTab =
  NotificationSettingsTab.Incidents;

/*
 * Each tab by the English name NotificationSettings gives it. Tests hold
 * these names to the rendered tabs so neither can drift.
 */
export const NOTIFICATION_SETTINGS_TAB_NAMES: Readonly<
  Record<NotificationSettingsTab, string>
> = {
  [NotificationSettingsTab.Incidents]: "Incidents",
  [NotificationSettingsTab.Alerts]: "Alerts",
  [NotificationSettingsTab.Monitoring]: "Monitoring",
  [NotificationSettingsTab.StatusPages]: "Status Pages",
  [NotificationSettingsTab.ScheduledMaintenance]: "Scheduled Maintenance",
  [NotificationSettingsTab.OnCall]: "On-Call",
  [NotificationSettingsTab.Security]: "Security",
};

/*
 * Fragment anchor that scrolls to and highlights the two shift-reminder rows
 * ("Before my on-call shift starts" and "My upcoming on-call shift is
 * reassigned") on the On-Call tab when opened from Calendar Feed's
 * "Choose how reminders reach you" link.
 */
export const NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR: string =
  "shift-reminders";

export const NOTIFICATION_SETTINGS_SHIFT_REMINDER_EVENTS: ReadonlyArray<NotificationSettingEventType> =
  [
    NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
    NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
  ];

/*
 * Which tab holds each NotificationSettingEventType. Exhaustive so any newly
 * added event type must declare its tab at compile time.
 */
export const NOTIFICATION_SETTINGS_TAB_BY_EVENT_TYPE: Readonly<
  Record<NotificationSettingEventType, NotificationSettingsTab>
> = {
  // Incidents
  [NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_REMINDER_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_MEMBER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_EPISODE_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_EPISODE_STATE_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_EPISODE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Incidents,
  [NotificationSettingEventType.SEND_INCIDENT_ADDED_TO_EPISODE_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Incidents,

  // Alerts
  [NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_STATE_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_REMINDER_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_NOTE_POSTED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_EPISODE_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_EPISODE_STATE_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_EPISODE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Alerts,
  [NotificationSettingEventType.SEND_ALERT_ADDED_TO_EPISODE_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Alerts,

  // Monitoring
  [NotificationSettingEventType.SEND_MONITOR_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_MONITOR_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_SLO_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_PROBE_STATUS_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_PROBE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_AI_AGENT_STATUS_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_AI_AGENT_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_DATA_ASSET_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_DATA_PIPELINE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_CLOUD_COST_REPORT_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_DASHBOARD_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_WORKFLOW_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_RUNBOOK_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_RUNNER_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  // A runner that stopped reporting, and came back, as a probe does.
  [NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,
  [NotificationSettingEventType.SEND_WORKFLOW_FAILING_OWNER_NOTIFICATION]:
    NotificationSettingsTab.Monitoring,

  // Status Pages
  [NotificationSettingEventType.SEND_STATUS_PAGE_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.StatusPages,
  [NotificationSettingEventType.SEND_STATUS_PAGE_ANNOUNCEMENT_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.StatusPages,
  [NotificationSettingEventType.SEND_STATUS_PAGE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.StatusPages,
  [NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION]:
    NotificationSettingsTab.StatusPages,
  [NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION]:
    NotificationSettingsTab.StatusPages,

  // Scheduled Maintenance
  [NotificationSettingEventType.SEND_SCHEDULED_MAINTENANCE_CREATED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.ScheduledMaintenance,
  [NotificationSettingEventType.SEND_SCHEDULED_MAINTENANCE_STATE_CHANGED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.ScheduledMaintenance,
  [NotificationSettingEventType.SEND_SCHEDULED_MAINTENANCE_REMINDER_OWNER_NOTIFICATION]:
    NotificationSettingsTab.ScheduledMaintenance,
  [NotificationSettingEventType.SEND_SCHEDULED_MAINTENANCE_NOTE_POSTED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.ScheduledMaintenance,
  [NotificationSettingEventType.SEND_SCHEDULED_MAINTENANCE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.ScheduledMaintenance,

  // On-Call
  [NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_INCOMING_CALL_MISSED_OWNER_NOTIFICATION]:
    NotificationSettingsTab.OnCall,
  [NotificationSettingEventType.SEND_INCOMING_CALL_POLICY_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.OnCall,

  // Security
  [NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_SECURITY_HUNT_FOUND_NOTIFICATION]:
    NotificationSettingsTab.Security,
  [NotificationSettingEventType.SEND_DATA_STORE_OWNER_ADDED_NOTIFICATION]:
    NotificationSettingsTab.Security,
};

/*
 * The tab an address asks for, or null for an absent or unknown value.
 * Trims and lowercases so typed or pasted URLs work cleanly.
 */
export const readNotificationSettingsTab: (
  value: string | null | undefined,
) => NotificationSettingsTab | null = (
  value: string | null | undefined,
): NotificationSettingsTab | null => {
  if (typeof value !== "string") {
    return null;
  }

  const normalized: string = value.trim().toLowerCase();

  for (const tab of NOTIFICATION_SETTINGS_TABS) {
    if (tab === normalized) {
      return tab;
    }
  }

  return null;
};

// The tab whose English display name this is, for syncing the opened tab back to the URL.
export const getNotificationSettingsTabByName: (
  name: string,
) => NotificationSettingsTab | null = (
  name: string,
): NotificationSettingsTab | null => {
  for (const tab of NOTIFICATION_SETTINGS_TABS) {
    if (NOTIFICATION_SETTINGS_TAB_NAMES[tab] === name) {
      return tab;
    }
  }

  return null;
};

// The query that opens a tab: empty for the first (bare address), `?tab=<slug>` for the rest.
export const getNotificationSettingsTabQuery: (
  tab: NotificationSettingsTab,
) => Dictionary<string> = (
  tab: NotificationSettingsTab,
): Dictionary<string> => {
  if (tab === DEFAULT_NOTIFICATION_SETTINGS_TAB) {
    return {};
  }

  return { [NOTIFICATION_SETTINGS_TAB_QUERY_PARAM]: tab };
};

// The tab that holds an event type; falls back to Incidents for an unknown value.
export const getNotificationSettingsTabForEventType: (
  eventType: NotificationSettingEventType,
) => NotificationSettingsTab = (
  eventType: NotificationSettingEventType,
): NotificationSettingsTab => {
  return (
    NOTIFICATION_SETTINGS_TAB_BY_EVENT_TYPE[eventType] ||
    DEFAULT_NOTIFICATION_SETTINGS_TAB
  );
};

// The query that opens Notification Settings on the tab holding this event type.
export const getNotificationSettingsTabQueryForEventType: (
  eventType: NotificationSettingEventType,
) => Dictionary<string> = (
  eventType: NotificationSettingEventType,
): Dictionary<string> => {
  return getNotificationSettingsTabQuery(
    getNotificationSettingsTabForEventType(eventType),
  );
};

/*
 * Which events a URL hash highlights on Notification Settings. Currently
 * `#shift-reminders` highlights the two shift-reminder rows on the On-Call tab.
 */
export const getHighlightedNotificationEventsForHash: (
  hash: string | null | undefined,
) => Array<NotificationSettingEventType> = (
  hash: string | null | undefined,
): Array<NotificationSettingEventType> => {
  if (typeof hash !== "string") {
    return [];
  }

  const normalized: string = hash.replace(/^#/, "").trim().toLowerCase();

  if (normalized === NOTIFICATION_SETTINGS_SHIFT_REMINDERS_ANCHOR) {
    return [...NOTIFICATION_SETTINGS_SHIFT_REMINDER_EVENTS];
  }

  return [];
};

export default NotificationSettingsTab;
