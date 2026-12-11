import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { WorkspaceMessageBlock } from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import SlackAlertMessages from "../Slack/Messages/Alert";
import { WorkspaceRecordActionState } from "../WorkspaceIncidentActions";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceChannelName from "../../../../Utils/Workspace/WorkspaceChannelName";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../WorkspaceCreatedCardLines";

export default class AlertWorkspaceMessages {
  @CaptureSpan()
  public static async createChannelsAndInviteUsersToChannels(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    alertNumber: number;
    alertNumberWithPrefix?: string;
    isPrivate?: boolean;
  }): Promise<WorkspaceChannelsCreated | null> {
    try {
      // we will notify the workspace about the alert creation with the bot tokken which is in WorkspaceProjectAuth Table.
      return await WorkspaceNotificationRuleService.createChannelsAndInviteUsersToChannelsBasedOnRules(
        {
          projectId: data.projectId,
          notificationFor: {
            alertId: data.alertId,
          },
          notificationRuleEventType: NotificationRuleEventType.Alert,
          channelNameParts: WorkspaceChannelName.forNumberedRecord({
            eventType: NotificationRuleEventType.Alert,
            number: data.alertNumber,
            numberWithPrefix: data.alertNumberWithPrefix,
          }),
          ...(data.isPrivate ? { isPrivate: true } : {}),
        },
      );
    } catch (err) {
      // log the error and continue.
      logger.error("Error in createChannelsAndInviteUsersToChannels", {
        projectId: data.projectId?.toString(),
        alertId: data.alertId?.toString(),
      });
      logger.error(err, {
        projectId: data.projectId?.toString(),
        alertId: data.alertId?.toString(),
      });
      return null;
    }
  }

  @CaptureSpan()
  public static async getAlertCreateMessageBlocks(data: {
    alertId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
    /*
     * Who is on the record (WorkspaceCreatedCardLines, #13787): its lines
     * go under the divider. None when left out.
     */
    card?: WorkspaceCreatedCard | null | undefined;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const { alertId, projectId, state } = data;

    const slackBlocks: WorkspaceMessageBlock[] =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId: alertId,
        projectId: projectId!,
        state: state,
      });

    const microsoftTeamsBlocks: WorkspaceMessageBlock[] =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId: alertId,
        projectId: projectId!,
        state: state,
      });

    const mattermostBlocks: WorkspaceMessageBlock[] =
      await SlackAlertMessages.getAlertCreateMessageBlocks({
        alertId: alertId,
        projectId: projectId!,
        state: state,
      });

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
