import { NotificationChannelKey } from "./NotificationChannelReadiness";
import {
  NOTIFICATION_SETTING_CHANNEL_COLUMNS,
  RowsByEvent,
  isChannelOn,
} from "./useNotificationSettingRows";
import UserNotificationSetting from "Common/Models/DatabaseModels/UserNotificationSetting";
import IconProp from "Common/Types/Icon/IconProp";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

export type NotificationPresetId =
  | "action-needed"
  | "standard"
  | "email-only"
  | "mute-non-critical";

export interface NotificationPresetDefinition {
  id: NotificationPresetId;
  title: string;
  description: string;
  icon: IconProp;
}

/*
 * Events where the person is directly asked to act (new incidents/alerts,
 * SLA breaches, assignments, approvals, coverage gaps, urgent security cases,
 * missed incoming calls, or on-call shift changes).
 */
export const ACTION_NEEDED_EVENTS: ReadonlySet<NotificationSettingEventType> =
  new Set<NotificationSettingEventType>([
    NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_INCIDENT_OWNER_ADDED_NOTIFICATION,
    NotificationSettingEventType.SEND_INCIDENT_MEMBER_ADDED_NOTIFICATION,
    NotificationSettingEventType.SEND_INCIDENT_EPISODE_CREATED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_ALERT_EPISODE_CREATED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR,
    NotificationSettingEventType.SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION,
    NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
    NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION,
    NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION,
    NotificationSettingEventType.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
    NotificationSettingEventType.SEND_INCOMING_CALL_MISSED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER,
    NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
    NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
  ]);

/*
 * Strictly critical events kept on under "Mute non-critical": new incidents,
 * SLA breaches, monitor downtime / coverage gaps, pending approvals, urgent
 * security escalations, missed incoming calls, and active shift starts.
 */
export const CRITICAL_ONLY_EVENTS: ReadonlySet<NotificationSettingEventType> =
  new Set<NotificationSettingEventType>([
    NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_INCIDENT_MEMBER_ADDED_NOTIFICATION,
    NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR,
    NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
    NotificationSettingEventType.SEND_INCOMING_CALL_MISSED_OWNER_NOTIFICATION,
    NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER,
    NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
  ]);

export const NOTIFICATION_PRESETS: ReadonlyArray<NotificationPresetDefinition> =
  [
    {
      id: "action-needed",
      title: translationKey("Action needed only"),
      description: translationKey(
        "Email and push only for incidents, alerts, approvals, assignments, and shifts.",
      ),
      icon: IconProp.Bolt,
    },
    {
      id: "standard",
      title: translationKey("Standard"),
      description: translationKey(
        "Email for every event, plus push for urgent and action-needed updates.",
      ),
      icon: IconProp.Bell,
    },
    {
      id: "email-only",
      title: translationKey("Email only"),
      description: translationKey(
        "Email for every event, with all other notification channels turned off.",
      ),
      icon: IconProp.Email,
    },
    {
      id: "mute-non-critical",
      title: translationKey("Mute non-critical"),
      description: translationKey(
        "Silence routine updates and keep only critical incidents, approvals, and shifts.",
      ),
      icon: IconProp.BellSlash,
    },
  ];

export type EventChannelPlan = Record<NotificationChannelKey, boolean>;

export function emptyChannelPlan(): EventChannelPlan {
  const plan: Partial<EventChannelPlan> = {};

  for (const channel of NOTIFICATION_SETTING_CHANNEL_COLUMNS) {
    plan[channel] = false;
  }

  return plan as EventChannelPlan;
}

export function buildNotificationPresetPlan(data: {
  presetId: NotificationPresetId;
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
}): Map<NotificationSettingEventType, EventChannelPlan> {
  const plan: Map<NotificationSettingEventType, EventChannelPlan> = new Map();

  for (const eventType of data.eventTypes) {
    const rowPlan: EventChannelPlan = emptyChannelPlan();

    switch (data.presetId) {
      case "action-needed": {
        if (ACTION_NEEDED_EVENTS.has(eventType)) {
          rowPlan.alertByEmail = true;
          rowPlan.alertByPush = true;
        }
        break;
      }
      case "standard": {
        rowPlan.alertByEmail = true;
        if (ACTION_NEEDED_EVENTS.has(eventType)) {
          rowPlan.alertByPush = true;
        }
        break;
      }
      case "email-only": {
        rowPlan.alertByEmail = true;
        break;
      }
      case "mute-non-critical": {
        if (CRITICAL_ONLY_EVENTS.has(eventType)) {
          rowPlan.alertByEmail = true;
          rowPlan.alertByPush = true;
        }
        break;
      }
    }

    plan.set(eventType, rowPlan);
  }

  return plan;
}

export function detectActiveNotificationPreset(data: {
  eventTypes: ReadonlyArray<NotificationSettingEventType>;
  rowsByEvent: RowsByEvent;
}): NotificationPresetId | null {
  for (const preset of NOTIFICATION_PRESETS) {
    const plan: Map<NotificationSettingEventType, EventChannelPlan> =
      buildNotificationPresetPlan({
        presetId: preset.id,
        eventTypes: data.eventTypes,
      });

    let matches: boolean = true;

    for (const eventType of data.eventTypes) {
      const expected: EventChannelPlan | undefined = plan.get(eventType);
      if (!expected) {
        continue;
      }

      const row: UserNotificationSetting | undefined =
        data.rowsByEvent.get(eventType);

      for (const channel of NOTIFICATION_SETTING_CHANNEL_COLUMNS) {
        if (isChannelOn(row, channel) !== expected[channel]) {
          matches = false;
          break;
        }
      }

      if (!matches) {
        break;
      }
    }

    if (matches) {
      return preset.id;
    }
  }

  return null;
}
