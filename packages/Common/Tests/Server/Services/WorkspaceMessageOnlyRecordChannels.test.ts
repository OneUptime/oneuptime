import WorkspaceNotificationLogService from "../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService, {
  NotificationFor,
  WorkspaceMarkdownNotification,
} from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceUtil from "../../../Server/Utils/Workspace/Workspace";
import { WorkspaceSendMessageResponse } from "../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspaceMarkdownNotificationJSON from "../../../Server/Utils/Workspace/WorkspaceMarkdownNotificationJSON";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import BaseNotificationRule from "../../../Types/Workspace/NotificationRules/BaseNotificationRule";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceMessagePayload from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A MESSAGE FOR THE RECORD'S OWN CHANNELS ONLY (#12682).
 *
 * An alert its episode or incident moved is told of its move again in its
 * own channel - one a rule with "Create a channel for each alert" opened for
 * it (AlertStatesChange) - and only there: the existing channels and the
 * Microsoft Teams chats its rules name would hear one message for each of
 * the thousand alerts an episode resolves (#12329). They hear of the move
 * from the episode or incident instead, whose own post counts the alerts.
 *
 * Here the whole way from sendWorkspaceMarkdownNotification to the payloads
 * handed to Slack and Microsoft Teams is the real code; only the record's
 * channels, the project's rules and the send itself are stand-ins.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12682000-0000-4000-8000-000000000001",
);
const ALERT_ID: ObjectID = new ObjectID("12682000-0000-4000-8000-000000000002");

const LINE: string =
  "👀 Changed **[Alert #7](https://oneuptime.test/a/7) State** to **Acknowledged**";

// The alert's own channels, one in each workspace.
const OWN_CHANNELS: Partial<
  Record<WorkspaceType, Array<NotificationRuleWorkspaceChannel>>
> = {
  [WorkspaceType.Slack]: [
    {
      id: "C0ALERT7",
      name: "alert-7",
      workspaceType: WorkspaceType.Slack,
    } as NotificationRuleWorkspaceChannel,
  ],
  [WorkspaceType.MicrosoftTeams]: [
    {
      id: "19:alert-7@thread.tacv2",
      name: "alert-7",
      workspaceType: WorkspaceType.MicrosoftTeams,
      teamId: "team-1",
    } as NotificationRuleWorkspaceChannel,
  ],
};

function rule(
  workspaceType: WorkspaceType,
  notificationRule: Partial<BaseNotificationRule>,
): WorkspaceNotificationRule {
  const workspaceRule: WorkspaceNotificationRule =
    new WorkspaceNotificationRule();
  workspaceRule.id = ObjectID.generate();
  workspaceRule.projectId = PROJECT_ID;
  workspaceRule.workspaceType = workspaceType;
  workspaceRule.eventType = NotificationRuleEventType.Alert;
  workspaceRule.name = "Every alert";
  workspaceRule.notificationRule = {
    _type: "AlertNotificationRule",
    filterCondition: FilterCondition.All,
    filters: [],
    shouldPostToExistingChannel: false,
    existingChannelNames: "",
    ...notificationRule,
  } as BaseNotificationRule;
  return workspaceRule;
}

// Rules that post every alert to #alerts, and in Microsoft Teams to a chat too.
const RULES: Partial<Record<WorkspaceType, Array<WorkspaceNotificationRule>>> =
  {
    [WorkspaceType.Slack]: [
      rule(WorkspaceType.Slack, {
        shouldPostToExistingChannel: true,
        existingChannelNames: "alerts",
      }),
    ],
    [WorkspaceType.MicrosoftTeams]: [
      rule(WorkspaceType.MicrosoftTeams, {
        shouldPostToExistingChannel: true,
        existingChannelNames: "alerts",
        shouldPostToExistingChat: true,
        existingChatIds: ["chat-ops"],
      } as Partial<BaseNotificationRule>),
    ],
  };

let posted: Array<WorkspaceMessagePayload>;
let rulesMatched: SpyInstance<
  typeof WorkspaceNotificationRuleService.getMatchingNotificationRules
>;

beforeEach(() => {
  posted = [];

  jest
    .spyOn(WorkspaceNotificationRuleService, "hasConnectedWorkspace")
    .mockResolvedValue(true);

  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "createChannelsForRulesThatNowMatch",
    )
    .mockResolvedValue([] as never);

  jest
    .spyOn(WorkspaceUtil, "getMessageBlocksByMarkdown")
    .mockImplementation((async (data: { markdown: string }) => {
      return [WorkspaceType.Slack, WorkspaceType.MicrosoftTeams].map(
        (workspaceType: WorkspaceType) => {
          return {
            workspaceType: workspaceType,
            messageBlocks: [
              { _type: "WorkspacePayloadMarkdown", text: data.markdown },
            ],
          };
        },
      );
    }) as never);

  jest
    .spyOn(
      // Private: jest.spyOn names public methods, so through a view typed as it is.
      WorkspaceNotificationRuleService as unknown as {
        getWorkspaceChannelsByNotificationFor: (typeof WorkspaceNotificationRuleService)["getWorkspaceChannelsByNotificationFor"];
      },
      "getWorkspaceChannelsByNotificationFor",
    )
    .mockImplementation(
      async (data: {
        workspaceType: WorkspaceType;
      }): Promise<Array<NotificationRuleWorkspaceChannel>> => {
        return OWN_CHANNELS[data.workspaceType] || [];
      },
    );

  rulesMatched = jest
    .spyOn(WorkspaceNotificationRuleService, "getMatchingNotificationRules")
    .mockImplementation((async (data: { workspaceType: WorkspaceType }) => {
      return RULES[data.workspaceType] || [];
    }) as never);

  jest
    .spyOn(WorkspaceUtil, "postMessageToAllWorkspaceChannelsAsBot")
    .mockImplementation((async (data: {
      messagePayloadsByWorkspace: Array<WorkspaceMessagePayload>;
    }): Promise<Array<WorkspaceSendMessageResponse>> => {
      posted.push(...data.messagePayloadsByWorkspace);
      return [];
    }) as never);

  jest
    .spyOn(WorkspaceNotificationLogService, "create")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function messageOfMovedAlert(
  onlyRecordChannels: boolean,
): WorkspaceMarkdownNotification {
  const notificationFor: NotificationFor = { alertId: ALERT_ID };

  return {
    projectId: PROJECT_ID,
    notificationFor: notificationFor,
    feedInfoInMarkdown: LINE,
    workspaceNotification: {
      sendWorkspaceNotification: true,
      ...(onlyRecordChannels ? { onlyRecordChannels: true } : {}),
      updateKinds: [NotificationRuleUpdateKind.StateChanges],
    },
  };
}

// Where each payload went: "<workspace>:<channel ids>|<channel names>|<chats>".
function whereSent(): Array<string> {
  return posted.map((payload: WorkspaceMessagePayload): string => {
    return `${payload.workspaceType}:${payload.channelIds.join(",")}|${payload.channelNames.join(",")}|${(payload.chatIds || []).join(",")}`;
  });
}

describe("a message for the record's own channels only (#12682)", () => {
  test("REGRESSION: an alert its episode moved is posted in its own channels, and not in the #alerts its rules name, nor their chats", async () => {
    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      messageOfMovedAlert(true),
    );

    expect(whereSent()).toEqual([
      "Slack:C0ALERT7||",
      "MicrosoftTeams:19:alert-7@thread.tacv2||",
    ]);

    for (const payload of posted) {
      expect(JSON.stringify(payload.messageBlocks)).toContain(
        "Changed **[Alert #7]",
      );
    }
  });

  test("the same message for every channel is posted where the alert's messages go, as it always was", async () => {
    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      messageOfMovedAlert(false),
    );

    expect(whereSent()).toEqual([
      "Slack:C0ALERT7||",
      "Slack:|alerts|",
      "MicrosoftTeams:19:alert-7@thread.tacv2||",
      "MicrosoftTeams:|alerts|",
      "MicrosoftTeams:||chat-ops",
    ]);
  });

  test("the rules that name existing channels and chats are not even matched for it", async () => {
    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      messageOfMovedAlert(true),
    );

    expect(rulesMatched).not.toHaveBeenCalled();
  });

  test("an alert with no channel of its own is posted nowhere", async () => {
    jest
      .spyOn(
        // Private: jest.spyOn names public methods, so through a view typed as it is.
        WorkspaceNotificationRuleService as unknown as {
          getWorkspaceChannelsByNotificationFor: (typeof WorkspaceNotificationRuleService)["getWorkspaceChannelsByNotificationFor"];
        },
        "getWorkspaceChannelsByNotificationFor",
      )
      .mockResolvedValue([]);

    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      messageOfMovedAlert(true),
    );

    expect(whereSent()).toEqual([]);
  });

  test("kept while its alert is being created and posted by another App server, it still goes to its own channels only", async () => {
    const stored: WorkspaceMarkdownNotification =
      WorkspaceMarkdownNotificationJSON.fromJSON(
        JSON.parse(
          JSON.stringify(
            WorkspaceMarkdownNotificationJSON.toJSON(messageOfMovedAlert(true)),
          ),
        ),
      );

    expect(stored.workspaceNotification.onlyRecordChannels).toBe(true);

    await WorkspaceNotificationRuleService.postStoredWorkspaceMarkdownNotification(
      WorkspaceMarkdownNotificationJSON.toJSON(stored),
    );

    expect(whereSent()).toEqual([
      "Slack:C0ALERT7||",
      "MicrosoftTeams:19:alert-7@thread.tacv2||",
    ]);
  });

  test("its destinations are asked for its own channels only", async () => {
    const destinations: SpyInstance<
      typeof WorkspaceNotificationRuleService.getMessageDestinations
    > = jest.spyOn(WorkspaceNotificationRuleService, "getMessageDestinations");

    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      messageOfMovedAlert(true),
    );

    expect(destinations).toHaveBeenCalledWith(
      expect.objectContaining({
        notificationFor: { alertId: ALERT_ID },
        updateKinds: [NotificationRuleUpdateKind.StateChanges],
        onlyRecordChannels: true,
      }),
    );
  });
});
