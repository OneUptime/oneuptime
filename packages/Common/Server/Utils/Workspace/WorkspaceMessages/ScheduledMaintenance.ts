import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { WorkspaceMessageBlock } from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import SlackScheduledMaintenanceMessages, {
  WorkspaceScheduledMaintenanceActionState,
} from "../Slack/Messages/ScheduledMaintenance";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceChannelName from "../../../../Utils/Workspace/WorkspaceChannelName";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../WorkspaceCreatedCardLines";

export default class ScheduledMaintenanceWorkspaceMessages {
  @CaptureSpan()
  public static async createChannelsAndInviteUsersToChannels(data: {
    projectId: ObjectID;
    scheduledMaintenanceId: ObjectID;
    scheduledMaintenanceNumber: number;
    scheduledMaintenanceNumberWithPrefix?: string;
  }): Promise<WorkspaceChannelsCreated | null> {
    try {
      // we will notify the workspace about the scheduledMaintenance creation with the bot tokken which is in WorkspaceProjectAuth Table.
      return await WorkspaceNotificationRuleService.createChannelsAndInviteUsersToChannelsBasedOnRules(
        {
          projectId: data.projectId,
          notificationFor: {
            scheduledMaintenanceId: data.scheduledMaintenanceId,
          },
          notificationRuleEventType:
            NotificationRuleEventType.ScheduledMaintenance,
          channelNameParts: WorkspaceChannelName.forNumberedRecord({
            eventType: NotificationRuleEventType.ScheduledMaintenance,
            number: data.scheduledMaintenanceNumber,
            numberWithPrefix: data.scheduledMaintenanceNumberWithPrefix,
          }),
        },
      );
    } catch (err) {
      // log the error and continue.
      logger.error(err);
      return null;
    }
  }

  @CaptureSpan()
  public static async getScheduledMaintenanceCreateMessageBlocks(data: {
    scheduledMaintenanceId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceScheduledMaintenanceActionState | undefined;
    /*
     * Who is on the record (WorkspaceCreatedCardLines, #13787): its lines
     * go under the divider. None when left out.
     */
    card?: WorkspaceCreatedCard | null | undefined;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const { scheduledMaintenanceId, projectId, state } = data;

    const slackBlocks: WorkspaceMessageBlock[] =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId: scheduledMaintenanceId,
          projectId: projectId!,
          state: state,
        },
      );

    const microsoftTeamsBlocks: WorkspaceMessageBlock[] =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId: scheduledMaintenanceId,
          projectId: projectId!,
          state: state,
        },
      );

    const mattermostBlocks: WorkspaceMessageBlock[] =
      await SlackScheduledMaintenanceMessages.getScheduledMaintenanceCreateMessageBlocks(
        {
          scheduledMaintenanceId: scheduledMaintenanceId,
          projectId: projectId!,
          state: state,
        },
      );

    return WorkspaceCreatedCardLines.withLinesInEach({
      blocksByWorkspaceType: [
          {
            workspaceType: WorkspaceType.Slack,
            messageBlocks: slackBlocks,
          },
          {
            workspaceType: WorkspaceType.MicrosoftTeams,
            messageBlocks: microsoftTeamsBlocks,
          },
          {
            workspaceType: WorkspaceType.Mattermost,
            messageBlocks: mattermostBlocks,
          },
          {
            workspaceType: WorkspaceType.Matrix,
            messageBlocks: mattermostBlocks,
          },
      ],
      card: data.card,
    });
  }
}
