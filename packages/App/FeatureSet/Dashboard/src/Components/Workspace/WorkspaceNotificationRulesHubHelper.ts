import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import WorkspaceNotificationRule from "Common/Models/DatabaseModels/WorkspaceNotificationRule";
import Route from "Common/Types/API/Route";
import BaseNotificationRule, {
  getAllExistingChannelNames,
} from "Common/Types/Workspace/NotificationRules/BaseNotificationRule";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

export type WorkspaceRuleProductKey =
  | "incidents"
  | "alerts"
  | "monitors"
  | "on-call"
  | "maintenance"
  | "security-events"
  | "slos";

export interface WorkspaceRuleProductDefinition {
  productKey: WorkspaceRuleProductKey;
  label: string;
  eventTypes: ReadonlyArray<NotificationRuleEventType>;
  defaultEventType: NotificationRuleEventType;
  routes: Readonly<Record<WorkspaceType, PageMap>>;
}

export const WORKSPACE_RULE_PRODUCTS: ReadonlyArray<WorkspaceRuleProductDefinition> =
  [
    {
      productKey: "incidents",
      label: translationKey("Incidents"),
      eventTypes: [
        NotificationRuleEventType.Incident,
        NotificationRuleEventType.IncidentEpisode,
      ],
      defaultEventType: NotificationRuleEventType.Incident,
      routes: {
        [WorkspaceType.Slack]: PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX,
      },
    },
    {
      productKey: "alerts",
      label: translationKey("Alerts"),
      eventTypes: [
        NotificationRuleEventType.Alert,
        NotificationRuleEventType.AlertEpisode,
      ],
      defaultEventType: NotificationRuleEventType.Alert,
      routes: {
        [WorkspaceType.Slack]: PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]: PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX,
      },
    },
    {
      productKey: "monitors",
      label: translationKey("Monitors"),
      eventTypes: [NotificationRuleEventType.Monitor],
      defaultEventType: NotificationRuleEventType.Monitor,
      routes: {
        [WorkspaceType.Slack]: PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]: PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX,
      },
    },
    {
      productKey: "on-call",
      label: translationKey("On-Call"),
      eventTypes: [NotificationRuleEventType.OnCallDutyPolicy],
      defaultEventType: NotificationRuleEventType.OnCallDutyPolicy,
      routes: {
        [WorkspaceType.Slack]: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]:
          PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX,
      },
    },
    {
      productKey: "maintenance",
      label: translationKey("Maintenance"),
      eventTypes: [NotificationRuleEventType.ScheduledMaintenance],
      defaultEventType: NotificationRuleEventType.ScheduledMaintenance,
      routes: {
        [WorkspaceType.Slack]:
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]:
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATRIX,
      },
    },
    {
      productKey: "security-events",
      label: translationKey("Security Events"),
      eventTypes: [
        NotificationRuleEventType.SecurityCase,
        NotificationRuleEventType.SecurityHunt,
      ],
      defaultEventType: NotificationRuleEventType.SecurityCase,
      routes: {
        [WorkspaceType.Slack]:
          PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]:
          PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX,
      },
    },
    {
      productKey: "slos",
      label: translationKey("SLOs"),
      eventTypes: [NotificationRuleEventType.ServiceLevelObjective],
      defaultEventType: NotificationRuleEventType.ServiceLevelObjective,
      routes: {
        [WorkspaceType.Slack]: PageMap.SLOS_WORKSPACE_CONNECTION_SLACK,
        [WorkspaceType.MicrosoftTeams]:
          PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        [WorkspaceType.Mattermost]:
          PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST,
        [WorkspaceType.Matrix]: PageMap.SLOS_WORKSPACE_CONNECTION_MATRIX,
      },
    },
  ];

export const EVENT_TYPE_DISPLAY_LABELS: Readonly<
  Record<NotificationRuleEventType, string>
> = {
  [NotificationRuleEventType.Incident]: translationKey("Incident"),
  [NotificationRuleEventType.IncidentEpisode]:
    translationKey("Incident Episode"),
  [NotificationRuleEventType.Alert]: translationKey("Alert"),
  [NotificationRuleEventType.AlertEpisode]: translationKey("Alert Episode"),
  [NotificationRuleEventType.Monitor]: translationKey("Monitor"),
  [NotificationRuleEventType.OnCallDutyPolicy]:
    translationKey("On-Call Policy"),
  [NotificationRuleEventType.ScheduledMaintenance]:
    translationKey("Maintenance Event"),
  [NotificationRuleEventType.SecurityCase]: translationKey("Security Case"),
  [NotificationRuleEventType.SecurityHunt]: translationKey("Security Hunt"),
  [NotificationRuleEventType.ServiceLevelObjective]: translationKey("SLO"),
};

export function getProductForEventType(
  eventType: NotificationRuleEventType | undefined,
): WorkspaceRuleProductDefinition | undefined {
  if (!eventType) {
    return undefined;
  }

  return WORKSPACE_RULE_PRODUCTS.find(
    (product: WorkspaceRuleProductDefinition): boolean => {
      return product.eventTypes.includes(eventType);
    },
  );
}

export function getEventTypeDisplayLabel(
  eventType: NotificationRuleEventType | undefined,
): string {
  if (!eventType) {
    return "";
  }

  return EVENT_TYPE_DISPLAY_LABELS[eventType] || eventType;
}

export function getContextualProductRuleRoute(data: {
  eventType: NotificationRuleEventType | undefined;
  workspaceType: WorkspaceType | undefined;
}): Route | null {
  if (!data.eventType || !data.workspaceType) {
    return null;
  }

  const product: WorkspaceRuleProductDefinition | undefined =
    getProductForEventType(data.eventType);

  if (!product) {
    return null;
  }

  const pageKey: PageMap | undefined = product.routes[data.workspaceType];

  if (!pageKey || !RouteMap[pageKey]) {
    return null;
  }

  return RouteUtil.populateRouteParams(RouteMap[pageKey] as Route);
}

export interface WorkspaceRuleTargetSummary {
  existingChannels: Array<string>;
  createsNewChannel: boolean;
  postsToChatsCount: number;
}

/*
 * Summarizes where a workspace notification rule posts so admins auditing a
 * renamed channel (for example `#ops-alerts`) can spot every rule across all
 * 7 products and 3 chat workspaces at a glance.
 */
export function getRuleTargetSummary(
  rule: WorkspaceNotificationRule,
): WorkspaceRuleTargetSummary {
  const payload:
    | (BaseNotificationRule & { shouldCreateNewChannel?: boolean | undefined })
    | undefined = rule.notificationRule as
    | (BaseNotificationRule & { shouldCreateNewChannel?: boolean | undefined })
    | undefined;

  const existingChannels: Array<string> = getAllExistingChannelNames(payload);

  const createsNewChannel: boolean = Boolean(payload?.shouldCreateNewChannel);
  const postsToChatsCount: number =
    payload?.shouldPostToExistingChat && Array.isArray(payload.existingChatIds)
      ? payload.existingChatIds.length
      : 0;

  return {
    existingChannels,
    createsNewChannel,
    postsToChatsCount,
  };
}

export interface WorkspaceRuleHubFilter {
  search: string;
  workspaceType: WorkspaceType | null;
  productKey: WorkspaceRuleProductKey | null;
}

export function filterWorkspaceNotificationRules(
  rules: ReadonlyArray<WorkspaceNotificationRule>,
  filter: WorkspaceRuleHubFilter,
): Array<WorkspaceNotificationRule> {
  const normalizedSearch: string = filter.search.trim().toLowerCase();
  const normalizedSearchWithoutHash: string = normalizedSearch.startsWith("#")
    ? normalizedSearch.slice(1)
    : normalizedSearch;

  return rules.filter((rule: WorkspaceNotificationRule): boolean => {
    if (filter.workspaceType && rule.workspaceType !== filter.workspaceType) {
      return false;
    }

    if (filter.productKey) {
      const product: WorkspaceRuleProductDefinition | undefined =
        getProductForEventType(rule.eventType);
      if (product?.productKey !== filter.productKey) {
        return false;
      }
    }

    if (!normalizedSearch) {
      return true;
    }

    const summary: WorkspaceRuleTargetSummary = getRuleTargetSummary(rule);
    const haystack: Array<string> = [
      rule.name || "",
      rule.description || "",
      getEventTypeDisplayLabel(rule.eventType),
      ...summary.existingChannels,
    ];

    return haystack.some((entry: string): boolean => {
      const lowered: string = entry.toLowerCase();
      return (
        lowered.includes(normalizedSearch) ||
        (normalizedSearchWithoutHash.length > 0 &&
          lowered.includes(normalizedSearchWithoutHash))
      );
    });
  });
}
