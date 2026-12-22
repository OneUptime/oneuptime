import CreateChannelNotificationRule from "../../Types/Workspace/NotificationRules/CreateChannelNotificationRule";
import NotificationRuleEventType from "../../Types/Workspace/NotificationRules/EventType";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";

// The kinds of record whose own channel keeps a topic.
export type WorkspaceChannelTopicEventType =
  | NotificationRuleEventType.Incident
  | NotificationRuleEventType.IncidentEpisode
  | NotificationRuleEventType.Alert
  | NotificationRuleEventType.AlertEpisode
  | NotificationRuleEventType.ScheduledMaintenance;

/*
 * WHICH CHANNELS ONEUPTIME KEEPS A TOPIC IN (#13788).
 *
 * The channels a rule creates for a record whose state moves - an
 * incident, an alert, an episode, a scheduled maintenance event - in a
 * workspace whose channels show a topic in their header: Slack (the
 * channel's topic), Mattermost (its header) and Matrix (the room's topic).
 * Not Microsoft Teams, whose channel has no topic in its header, only a
 * description in its details, which the app may not change. Not a monitor's
 * or an on-call policy's channel either: they are about many records over
 * time, and say each one as it comes.
 *
 * A rule keeps its channel's topic unless it is told not to
 * (keepChannelTopicUpToDate: false, its Keep the channel topic up to date
 * switch turned off): on for a new rule, and for every rule saved before
 * the switch. A channel two rules share keeps its topic only if neither
 * turned it off.
 */
export default class WorkspaceChannelTopicSetting {
  // The workspaces whose channels show a topic OneUptime can keep.
  public static readonly WORKSPACE_TYPES: ReadonlyArray<WorkspaceType> = [
    WorkspaceType.Slack,
    WorkspaceType.Mattermost,
    WorkspaceType.Matrix,
  ];

  // The kinds of record whose own channel keeps a topic.
  public static readonly EVENT_TYPES: ReadonlyArray<WorkspaceChannelTopicEventType> =
    [
      NotificationRuleEventType.Incident,
      NotificationRuleEventType.IncidentEpisode,
      NotificationRuleEventType.Alert,
      NotificationRuleEventType.AlertEpisode,
      NotificationRuleEventType.ScheduledMaintenance,
    ];

  public static isWorkspaceWithTopic(
    workspaceType: WorkspaceType | null | undefined,
  ): boolean {
    return Boolean(
      workspaceType &&
        WorkspaceChannelTopicSetting.WORKSPACE_TYPES.includes(workspaceType),
    );
  }

  public static isEventTypeWithTopic(
    eventType: NotificationRuleEventType | null | undefined,
  ): eventType is WorkspaceChannelTopicEventType {
    return Boolean(
      eventType &&
        (
          WorkspaceChannelTopicSetting.EVENT_TYPES as ReadonlyArray<NotificationRuleEventType>
        ).includes(eventType),
    );
  }

  /*
   * Whether a rule's form offers the switch: for a rule that creates a
   * channel with a topic.
   */
  public static isOffered(data: {
    workspaceType: WorkspaceType | null | undefined;
    eventType: NotificationRuleEventType | null | undefined;
  }): boolean {
    return (
      WorkspaceChannelTopicSetting.isWorkspaceWithTopic(data.workspaceType) &&
      WorkspaceChannelTopicSetting.isEventTypeWithTopic(data.eventType)
    );
  }

  /*
   * Whether a rule keeps its channel's topic: unless its switch was turned
   * off. Stored JSON, so only a false that is a boolean turns it off.
   */
  public static isKeptByRule(
    rule: Partial<CreateChannelNotificationRule> | null | undefined,
  ): boolean {
    return rule?.keepChannelTopicUpToDate !== false;
  }

  /*
   * Whether a channel's topic is kept, by the rules that asked for it (its
   * first rule, and every rule that shares it): unless one of them turned
   * it off. A rule that is gone says nothing, so a channel whose rules are
   * all gone keeps its topic, as a rule that never said would.
   */
  public static isKeptForChannel(data: {
    channelRuleIds: Array<string>;
    rulesById: Map<string, Partial<CreateChannelNotificationRule>>;
  }): boolean {
    return data.channelRuleIds.every((ruleId: string): boolean => {
      const rule: Partial<CreateChannelNotificationRule> | undefined =
        data.rulesById.get(ruleId.toLowerCase());

      return WorkspaceChannelTopicSetting.isKeptByRule(rule);
    });
  }
}
