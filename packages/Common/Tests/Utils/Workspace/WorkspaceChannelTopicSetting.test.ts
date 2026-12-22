import { describe, expect, test } from "@jest/globals";
import CreateChannelNotificationRule from "../../../Types/Workspace/NotificationRules/CreateChannelNotificationRule";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import WorkspaceChannelTopicSetting from "../../../Utils/Workspace/WorkspaceChannelTopicSetting";

/*
 * WHICH CHANNELS ONEUPTIME KEEPS A TOPIC IN (#13788).
 *
 * The channels a rule creates for an incident, an alert, an episode or a
 * maintenance event, in Slack, Mattermost and Matrix - whose channels show
 * a topic in their header - unless the rule's Keep the channel topic up to
 * date switch is off. A rule saved before the switch keeps it too.
 */

function rules(
  entries: Array<[string, Partial<CreateChannelNotificationRule>]>,
): Map<string, Partial<CreateChannelNotificationRule>> {
  return new Map<string, Partial<CreateChannelNotificationRule>>(entries);
}

describe("where a channel's topic is kept", () => {
  test("in Slack, Mattermost and Matrix, never Microsoft Teams", () => {
    expect(
      WorkspaceChannelTopicSetting.isWorkspaceWithTopic(WorkspaceType.Slack),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isWorkspaceWithTopic(
        WorkspaceType.Mattermost,
      ),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isWorkspaceWithTopic(WorkspaceType.Matrix),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isWorkspaceWithTopic(
        WorkspaceType.MicrosoftTeams,
      ),
    ).toBe(false);
    expect(WorkspaceChannelTopicSetting.isWorkspaceWithTopic(undefined)).toBe(
      false,
    );
  });

  test("for the channels of incidents, alerts, episodes and maintenance events", () => {
    for (const eventType of [
      NotificationRuleEventType.Incident,
      NotificationRuleEventType.IncidentEpisode,
      NotificationRuleEventType.Alert,
      NotificationRuleEventType.AlertEpisode,
      NotificationRuleEventType.ScheduledMaintenance,
    ]) {
      expect({
        eventType,
        kept: WorkspaceChannelTopicSetting.isEventTypeWithTopic(eventType),
      }).toEqual({ eventType, kept: true });
    }

    // A monitor's and an on-call policy's channels are about many records.
    for (const eventType of [
      NotificationRuleEventType.Monitor,
      NotificationRuleEventType.OnCallDutyPolicy,
      NotificationRuleEventType.SecurityCase,
      NotificationRuleEventType.ServiceLevelObjective,
    ]) {
      expect({
        eventType,
        kept: WorkspaceChannelTopicSetting.isEventTypeWithTopic(eventType),
      }).toEqual({ eventType, kept: false });
    }
  });

  test("the rule form offers the switch only where it does something", () => {
    expect(
      WorkspaceChannelTopicSetting.isOffered({
        workspaceType: WorkspaceType.Slack,
        eventType: NotificationRuleEventType.Incident,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isOffered({
        workspaceType: WorkspaceType.MicrosoftTeams,
        eventType: NotificationRuleEventType.Incident,
      }),
    ).toBe(false);
    expect(
      WorkspaceChannelTopicSetting.isOffered({
        workspaceType: WorkspaceType.Mattermost,
        eventType: NotificationRuleEventType.Monitor,
      }),
    ).toBe(false);
  });
});

describe("whether a rule keeps its channel's topic", () => {
  test("yes unless its switch is off, a rule saved before the switch included", () => {
    expect(WorkspaceChannelTopicSetting.isKeptByRule({})).toBe(true);
    expect(WorkspaceChannelTopicSetting.isKeptByRule(undefined)).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isKeptByRule({
        keepChannelTopicUpToDate: true,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isKeptByRule({
        keepChannelTopicUpToDate: false,
      }),
    ).toBe(false);
  });

  test("only a false that is a boolean turns it off", () => {
    expect(
      WorkspaceChannelTopicSetting.isKeptByRule({
        keepChannelTopicUpToDate: "false" as unknown as boolean,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isKeptByRule({
        keepChannelTopicUpToDate: null as unknown as boolean,
      }),
    ).toBe(true);
  });

  test("a channel two rules share keeps it only if neither turned it off", () => {
    const rulesById: Map<
      string,
      Partial<CreateChannelNotificationRule>
    > = rules([
      ["rule-a", {}],
      ["rule-b", { keepChannelTopicUpToDate: true }],
      ["rule-off", { keepChannelTopicUpToDate: false }],
    ]);

    expect(
      WorkspaceChannelTopicSetting.isKeptForChannel({
        channelRuleIds: ["rule-a", "rule-b"],
        rulesById,
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isKeptForChannel({
        channelRuleIds: ["rule-a", "rule-off"],
        rulesById,
      }),
    ).toBe(false);
  });

  test("finds a rule whatever the case of its id, as channels name it", () => {
    expect(
      WorkspaceChannelTopicSetting.isKeptForChannel({
        channelRuleIds: ["RULE-OFF"],
        rulesById: rules([["rule-off", { keepChannelTopicUpToDate: false }]]),
      }),
    ).toBe(false);
  });

  test("a rule that is gone says nothing: its channel keeps its topic", () => {
    expect(
      WorkspaceChannelTopicSetting.isKeptForChannel({
        channelRuleIds: ["deleted-rule"],
        rulesById: rules([]),
      }),
    ).toBe(true);
    expect(
      WorkspaceChannelTopicSetting.isKeptForChannel({
        channelRuleIds: [],
        rulesById: rules([]),
      }),
    ).toBe(true);
  });
});
