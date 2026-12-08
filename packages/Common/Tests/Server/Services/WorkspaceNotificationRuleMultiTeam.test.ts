import { afterEach, describe, expect, jest, test } from "@jest/globals";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import { WorkspaceChannel } from "../../../Server/Utils/Workspace/WorkspaceBase";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import BaseNotificationRule, {
  getAllExistingChannelNames,
  getExistingTeamChannelGroups,
  splitExistingChannelNames,
} from "../../../Types/Workspace/NotificationRules/BaseNotificationRule";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import { NotificationRuleConditionUtil } from "../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import IncidentNotificationRule from "../../../Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";

jest.mock("../../../Server/Utils/Logger");

const PROJECT_ID: ObjectID = new ObjectID(
  "c3000000-0000-4000-8000-000000000001",
);
const RULE_ID: ObjectID = new ObjectID("c3000000-0000-4000-8000-000000000011");

const OPS_TEAM_ID: string = "teams-group-ops";
const EXEC_TEAM_ID: string = "teams-group-exec";
const SUPPORT_TEAM_ID: string = "teams-group-support";

function makeTeamsRule(
  overrides: Partial<IncidentNotificationRule> = {},
): WorkspaceNotificationRule {
  const rule: WorkspaceNotificationRule = new WorkspaceNotificationRule(
    RULE_ID,
  );
  rule.projectId = PROJECT_ID;
  rule.name = "Critical Incident Multi-Team Broadcast";
  rule.workspaceType = WorkspaceType.MicrosoftTeams;
  rule.eventType = NotificationRuleEventType.Incident;
  rule.notificationRule = {
    _type: "IncidentNotificationRule",
    filterCondition: FilterCondition.All,
    filters: [],
    shouldPostToExistingChannel: true,
    existingTeam: OPS_TEAM_ID,
    existingChannelNames: "Incidents, Bridge",
    additionalExistingTeamChannels: [
      {
        teamId: EXEC_TEAM_ID,
        channelNames: "General, Executive Updates",
      },
      {
        teamId: SUPPORT_TEAM_ID,
        channelNames: "General",
      },
    ],
    shouldCreateNewChannel: false,
    newChannelTemplateName: "",
    inviteTeamsToNewChannel: [],
    inviteUsersToNewChannel: [],
    shouldInviteOwnersToNewChannel: false,
    archiveChannelAutomatically: false,
    shouldAutomaticallyInviteOnCallUsersToNewChannel: false,
    ...overrides,
  } as IncidentNotificationRule;
  return rule;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Multi-team existing channels in a single Microsoft Teams Notification Rule", () => {
  describe("BaseNotificationRule helper functions", () => {
    test("splitExistingChannelNames trims, splits on commas, and drops blanks", () => {
      expect(splitExistingChannelNames(" Incidents , , General , ")).toEqual([
        "Incidents",
        "General",
      ]);
      expect(splitExistingChannelNames(undefined)).toEqual([]);
      expect(splitExistingChannelNames("   ")).toEqual([]);
    });

    test("getExistingTeamChannelGroups returns primary team plus all additional team groups", () => {
      const rule: IncidentNotificationRule = makeTeamsRule()
        .notificationRule as IncidentNotificationRule;

      expect(getExistingTeamChannelGroups(rule)).toEqual([
        {
          teamId: OPS_TEAM_ID,
          channelNames: ["Incidents", "Bridge"],
        },
        {
          teamId: EXEC_TEAM_ID,
          channelNames: ["General", "Executive Updates"],
        },
        {
          teamId: SUPPORT_TEAM_ID,
          channelNames: ["General"],
        },
      ]);
    });

    test("getExistingTeamChannelGroups stays backwards-compatible when additionalExistingTeamChannels is omitted", () => {
      const legacyRule: Partial<BaseNotificationRule> = {
        shouldPostToExistingChannel: true,
        existingTeam: OPS_TEAM_ID,
        existingChannelNames: "Incidents, Ops",
      };

      expect(getExistingTeamChannelGroups(legacyRule)).toEqual([
        {
          teamId: OPS_TEAM_ID,
          channelNames: ["Incidents", "Ops"],
        },
      ]);
      expect(getAllExistingChannelNames(legacyRule)).toEqual([
        "Incidents",
        "Ops",
      ]);
    });

    test("getAllExistingChannelNames deduplicates identical channel names for summary lists", () => {
      const rule: IncidentNotificationRule = makeTeamsRule()
        .notificationRule as IncidentNotificationRule;

      expect(getAllExistingChannelNames(rule)).toEqual([
        "Incidents",
        "Bridge",
        "General",
        "Executive Updates",
      ]);
    });
  });

  describe("NotificationRuleConditionUtil.getValidationError", () => {
    test("accepts a valid Microsoft Teams rule with primary and additional teams", () => {
      const rule: IncidentNotificationRule = makeTeamsRule()
        .notificationRule as IncidentNotificationRule;

      expect(
        NotificationRuleConditionUtil.getValidationError({
          notificationRule: rule,
          workspaceType: WorkspaceType.MicrosoftTeams,
          eventType: NotificationRuleEventType.Incident,
        }),
      ).toBeNull();
    });

    test("rejects an additional Microsoft Teams row with missing teamId", () => {
      const rule: IncidentNotificationRule = makeTeamsRule({
        additionalExistingTeamChannels: [
          {
            teamId: "",
            channelNames: "General",
          },
        ],
      }).notificationRule as IncidentNotificationRule;

      expect(
        NotificationRuleConditionUtil.getValidationError({
          notificationRule: rule,
          workspaceType: WorkspaceType.MicrosoftTeams,
          eventType: NotificationRuleEventType.Incident,
        }),
      ).toContain("select a Microsoft Teams team");
    });

    test("rejects an additional row with blank channelNames", () => {
      const rule: IncidentNotificationRule = makeTeamsRule({
        additionalExistingTeamChannels: [
          {
            teamId: EXEC_TEAM_ID,
            channelNames: " ,  ",
          },
        ],
      }).notificationRule as IncidentNotificationRule;

      expect(
        NotificationRuleConditionUtil.getValidationError({
          notificationRule: rule,
          workspaceType: WorkspaceType.MicrosoftTeams,
          eventType: NotificationRuleEventType.Incident,
        }),
      ).toContain("channel name is required for every additional team row");
    });
  });

  describe("WorkspaceNotificationRuleService.getExistingChannelNamesFromNotificationRules", () => {
    test("resolves all channels across primary and additional Teams, keeping same-named channels in different Teams distinct and deduplicating same-team duplicates", () => {
      // Include a duplicate (OPS_TEAM_ID, "Incidents") in additional rows to prove dedupe.
      const rule: WorkspaceNotificationRule = makeTeamsRule({
        additionalExistingTeamChannels: [
          {
            teamId: EXEC_TEAM_ID,
            channelNames: "General, Executive Updates",
          },
          {
            teamId: SUPPORT_TEAM_ID,
            channelNames: "General",
          },
          {
            teamId: OPS_TEAM_ID,
            channelNames: "Incidents",
          },
        ],
      });

      const recordedCallbacks: Array<{
        ruleIndex: number;
        channelName: string;
        teamId: string | undefined;
      }> = [];

      const resolved: Array<WorkspaceChannel> =
        WorkspaceNotificationRuleService.getExistingChannelNamesFromNotificationRules(
          {
            notificationRules: [rule.notificationRule as BaseNotificationRule],
            workspaceType: WorkspaceType.MicrosoftTeams,
            onRuleChannel: (ruleIndex: number, channel: WorkspaceChannel) => {
              recordedCallbacks.push({
                ruleIndex,
                channelName: channel.name,
                teamId: channel.teamId,
              });
            },
          },
        );

      /*
       * All 5 distinct (team, channel) destinations resolved:
       * Ops/Incidents, Ops/Bridge, Exec/General, Exec/Executive Updates, Support/General.
       */
      expect(resolved).toHaveLength(5);
      expect(
        resolved.map((channel: WorkspaceChannel) => {
          return `${channel.teamId}:${channel.name}`;
        }),
      ).toEqual([
        `${OPS_TEAM_ID}:Incidents`,
        `${OPS_TEAM_ID}:Bridge`,
        `${EXEC_TEAM_ID}:General`,
        `${EXEC_TEAM_ID}:Executive Updates`,
        `${SUPPORT_TEAM_ID}:General`,
      ]);

      /*
       * Callback invoked for every rule-channel entry (including the deduped 6th reference,
       * pointing to the kept channel object so delivery logs still credit the rule).
       */
      expect(recordedCallbacks).toHaveLength(6);
      expect(recordedCallbacks[5]).toEqual({
        ruleIndex: 0,
        channelName: "Incidents",
        teamId: OPS_TEAM_ID,
      });
    });

    test("also deduplicates when two separate rules target overlapping (team, channel) pairs while preserving different teams with the same channel name", () => {
      const ruleA: BaseNotificationRule = makeTeamsRule({
        existingTeam: OPS_TEAM_ID,
        existingChannelNames: "General",
        additionalExistingTeamChannels: [
          { teamId: EXEC_TEAM_ID, channelNames: "General" },
        ],
      }).notificationRule as BaseNotificationRule;

      const ruleB: BaseNotificationRule = makeTeamsRule({
        existingTeam: EXEC_TEAM_ID,
        existingChannelNames: "General",
        additionalExistingTeamChannels: [
          { teamId: SUPPORT_TEAM_ID, channelNames: "General" },
        ],
      }).notificationRule as BaseNotificationRule;

      const resolved: Array<WorkspaceChannel> =
        WorkspaceNotificationRuleService.getExistingChannelNamesFromNotificationRules(
          {
            notificationRules: [ruleA, ruleB],
            workspaceType: WorkspaceType.MicrosoftTeams,
          },
        );

      expect(
        resolved.map((channel: WorkspaceChannel) => {
          return `${channel.teamId}:${channel.name}`;
        }),
      ).toEqual([
        `${OPS_TEAM_ID}:General`,
        `${EXEC_TEAM_ID}:General`,
        `${SUPPORT_TEAM_ID}:General`,
      ]);
    });
  });
});
