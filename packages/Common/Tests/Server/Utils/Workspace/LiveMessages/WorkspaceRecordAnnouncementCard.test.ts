import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import WorkspaceLiveMessage from "../../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import DatabaseConfig from "../../../../../Server/DatabaseConfig";
import WorkspaceLiveMessageService from "../../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceLiveMessages, {
  WorkspaceLiveMessageEdit,
} from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceLiveMessages";
import WorkspaceRecordAnnouncementCard from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import MicrosoftTeamsUtil from "../../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackActionType from "../../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import SlackUtil from "../../../../../Server/Utils/Workspace/Slack/Slack";
import Hostname from "../../../../../Types/API/Hostname";
import Protocol from "../../../../../Types/API/Protocol";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageDestinationType,
} from "../../../../../Types/Workspace/WorkspaceLiveMessageKey";
import {
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
  WorkspacePayloadContext,
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-2222-4333-8444-555555555555",
);
const RECORD_ID: ObjectID = new ObjectID(
  "22222222-3333-4444-8555-666666666666",
);

function makeKeptMessage(
  workspaceType: WorkspaceType,
  leadBlocks: Array<WorkspaceMessageBlock> = [
    {
      _type: "WorkspacePayloadMarkdown",
      text: "**Incident #42**: Checkout API is down",
    } as WorkspacePayloadMarkdown,
  ],
): WorkspaceLiveMessage {
  const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
  row.id = ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.workspaceType = workspaceType;
  row.messageKey = WorkspaceLiveMessageKey.forRecordAnnouncement(
    WorkspaceLiveMessageAnnouncementRecordType.Incident,
    RECORD_ID,
  );
  row.destinationType = WorkspaceLiveMessageDestinationType.Channel;
  row.channelId = "C12345";
  row.messageId = "1700000000.000100";
  row.contentHash = "old-hash";
  row.messageData = { leadBlocks };
  return row;
}

describe("WorkspaceRecordAnnouncementCard", () => {
  beforeEach(() => {
    jest
      .spyOn(DatabaseConfig, "getHost")
      .mockResolvedValue(new Hostname("oneuptime.test"));
    jest
      .spyOn(DatabaseConfig, "getHttpProtocol")
      .mockResolvedValue(Protocol.HTTPS);
    jest
      .spyOn(WorkspaceLiveMessages, "withLock")
      .mockImplementation(
        async <T>(_key: string, work: () => Promise<T>): Promise<T> => {
          return await work();
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("builds distinct keys per record type and id", () => {
    const keys: Array<string> = [
      WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.Incident,
        RECORD_ID,
      ),
      WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.Alert,
        RECORD_ID,
      ),
      WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
        RECORD_ID,
      ),
      WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        RECORD_ID,
      ),
      WorkspaceLiveMessageKey.forRecordAnnouncement(
        WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
        RECORD_ID,
      ),
    ];

    expect(new Set(keys).size).toBe(5);
    expect(keys[0]).toBe(
      `RecordAnnouncement:incident:${RECORD_ID.toString().toLowerCase()}`,
    );
  });

  test("updates Slack and Microsoft Teams incident announcement cards in place on Acknowledge", async () => {
    const slackKept: WorkspaceLiveMessage = makeKeptMessage(
      WorkspaceType.Slack,
    );
    const teamsKept: WorkspaceLiveMessage = makeKeptMessage(
      WorkspaceType.MicrosoftTeams,
    );

    jest
      .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
      .mockResolvedValue([slackKept, teamsKept]);

    const updateSpy: SpyInstance<typeof WorkspaceLiveMessages.updateKept> = jest
      .spyOn(WorkspaceLiveMessages, "updateKept")
      .mockResolvedValue(WorkspaceLiveMessageEdit.Updated);

    await WorkspaceRecordAnnouncementCard.refresh({
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: RECORD_ID,
      stateName: "Acknowledged",
      stateEmoji: "👀",
      isAcknowledged: true,
      isResolved: false,
    });

    expect(updateSpy).toHaveBeenCalledTimes(2);

    const slackUpdatedBlocks: Array<WorkspaceMessageBlock> =
      updateSpy.mock.calls[0]![0].messageBlocks;
    expect(slackUpdatedBlocks[0]).toEqual(
      slackKept.messageData!.leadBlocks![0],
    );
    expect(slackUpdatedBlocks[1]).toEqual({ _type: "WorkspacePayloadDivider" });
    expect(slackUpdatedBlocks[2]).toEqual({
      _type: "WorkspacePayloadContext",
      text: "👀 Current State: **Acknowledged**",
    } as WorkspacePayloadContext);

    const buttonsBlock: WorkspacePayloadButtons =
      slackUpdatedBlocks[3] as WorkspacePayloadButtons;
    expect(
      buttonsBlock.buttons.map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [SlackActionType.ResolveIncident, true],
      [SlackActionType.ViewAddIncidentNote, false],
      [SlackActionType.ViewIncident, false],
    ]);
    expect(buttonsBlock.menuButtons).toHaveLength(5);

    // Slack renders Resolve as style: "primary"
    const renderedSlack: Array<JSONObject> =
      SlackUtil.getBlocksFromWorkspaceMessagePayload({
        messageBlocks: slackUpdatedBlocks,
      });
    const slackActions: Array<JSONObject> = (renderedSlack[3] as JSONObject)[
      "elements"
    ] as Array<JSONObject>;
    expect(slackActions[0]!["action_id"]).toBe(SlackActionType.ResolveIncident);
    expect(slackActions[0]!["style"]).toBe("primary");

    // Teams renders Resolve as style: "positive"
    const teamsUpdatedBlocks: Array<WorkspaceMessageBlock> =
      updateSpy.mock.calls[1]![0].messageBlocks;
    const teamsCard: JSONObject =
      MicrosoftTeamsUtil.buildAdaptiveCardFromMessageBlocks({
        messageBlocks: teamsUpdatedBlocks,
      });
    const teamsActions: Array<JSONObject> = teamsCard[
      "actions"
    ] as Array<JSONObject>;
    expect((teamsActions[0]!["data"] as JSONObject)["action"]).toBe(
      SlackActionType.ResolveIncident,
    );
    expect(teamsActions[0]!["style"]).toBe("positive");
  });

  test("removes Acknowledge and Resolve buttons on Resolved alerts while preserving Add Note, View, and overflow menu", async () => {
    const alertKept: WorkspaceLiveMessage = makeKeptMessage(
      WorkspaceType.Slack,
    );
    alertKept.messageKey = WorkspaceLiveMessageKey.forRecordAnnouncement(
      WorkspaceLiveMessageAnnouncementRecordType.Alert,
      RECORD_ID,
    );

    jest
      .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
      .mockResolvedValue([alertKept]);

    const updateSpy: SpyInstance<typeof WorkspaceLiveMessages.updateKept> = jest
      .spyOn(WorkspaceLiveMessages, "updateKept")
      .mockResolvedValue(WorkspaceLiveMessageEdit.Updated);

    await WorkspaceRecordAnnouncementCard.refresh({
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Alert,
      recordId: RECORD_ID,
      stateName: "Resolved",
      stateEmoji: "✅",
      isAcknowledged: true,
      isResolved: true,
    });

    expect(updateSpy).toHaveBeenCalledTimes(1);
    const blocks: Array<WorkspaceMessageBlock> =
      updateSpy.mock.calls[0]![0].messageBlocks;
    expect(blocks[2]).toEqual({
      _type: "WorkspacePayloadContext",
      text: "✅ Current State: **Resolved**",
    });

    const buttonsBlock: WorkspacePayloadButtons =
      blocks[3] as WorkspacePayloadButtons;
    expect(
      buttonsBlock.buttons.map((button: WorkspaceMessagePayloadButton) => {
        return button.actionId;
      }),
    ).toEqual([SlackActionType.ViewAddAlertNote, SlackActionType.ViewAlert]);
    expect(
      (buttonsBlock.menuButtons || []).map(
        (button: WorkspaceMessagePayloadButton) => {
          return button.actionId;
        },
      ),
    ).toEqual([
      SlackActionType.ViewExecuteAlertOnCallPolicy,
      SlackActionType.ViewChangeAlertState,
    ]);
  });

  test("updates ScheduledMaintenance announcement cards when moving to Ongoing and Completed", async () => {
    const kept: WorkspaceLiveMessage = makeKeptMessage(WorkspaceType.Slack);

    jest
      .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
      .mockResolvedValue([kept]);

    const updateSpy: SpyInstance<typeof WorkspaceLiveMessages.updateKept> = jest
      .spyOn(WorkspaceLiveMessages, "updateKept")
      .mockResolvedValue(WorkspaceLiveMessageEdit.Updated);

    await WorkspaceRecordAnnouncementCard.refresh({
      projectId: PROJECT_ID,
      recordType:
        WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
      recordId: RECORD_ID,
      stateName: "Ongoing",
      stateEmoji: "⏳",
      isOngoing: true,
      isEnded: false,
    });

    const ongoingButtons: WorkspacePayloadButtons = updateSpy.mock.calls[0]![0]
      .messageBlocks[3] as WorkspacePayloadButtons;
    expect(
      ongoingButtons.buttons.map((button: WorkspaceMessagePayloadButton) => {
        return [button.actionId, Boolean(button.isPrimary)];
      }),
    ).toEqual([
      [SlackActionType.MarkScheduledMaintenanceAsComplete, true],
      [SlackActionType.ViewScheduledMaintenance, false],
    ]);

    await WorkspaceRecordAnnouncementCard.refresh({
      projectId: PROJECT_ID,
      recordType:
        WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance,
      recordId: RECORD_ID,
      stateName: "Completed",
      stateEmoji: "✅",
      isOngoing: false,
      isEnded: true,
    });

    const completedButtons: WorkspacePayloadButtons = updateSpy.mock
      .calls[1]![0].messageBlocks[3] as WorkspacePayloadButtons;
    expect(
      completedButtons.buttons.map((button: WorkspaceMessagePayloadButton) => {
        return button.actionId;
      }),
    ).toEqual([SlackActionType.ViewScheduledMaintenance]);
  });

  test("skips kept rows with no saved leadBlocks and never throws on errors", async () => {
    const emptyLead: WorkspaceLiveMessage = makeKeptMessage(
      WorkspaceType.Slack,
      [],
    );

    jest
      .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
      .mockResolvedValue([emptyLead]);

    const updateSpy: SpyInstance<typeof WorkspaceLiveMessages.updateKept> = jest
      .spyOn(WorkspaceLiveMessages, "updateKept")
      .mockResolvedValue(WorkspaceLiveMessageEdit.Updated);

    await WorkspaceRecordAnnouncementCard.refresh({
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode,
      recordId: RECORD_ID,
      stateName: "Acknowledged",
      isAcknowledged: true,
      isResolved: false,
    });

    expect(updateSpy).not.toHaveBeenCalled();

    jest
      .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
      .mockRejectedValue(new Error("database unavailable"));

    await expect(
      WorkspaceRecordAnnouncementCard.refresh({
        projectId: PROJECT_ID,
        recordType: WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode,
        recordId: RECORD_ID,
        stateName: "Resolved",
        isResolved: true,
      }),
    ).resolves.toBeUndefined();
  });
});
