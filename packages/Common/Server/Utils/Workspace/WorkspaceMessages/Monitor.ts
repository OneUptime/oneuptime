import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { WorkspaceMessageBlock } from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import SlackMonitorMessages from "../Slack/Messages/Monitor";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceChannelName from "../../../../Utils/Workspace/WorkspaceChannelName";

export default class MonitorWorkspaceMessages {
  @CaptureSpan()
  public static async createChannelsAndInviteUsersToChannels(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    monitorName: string;
  }): Promise<WorkspaceChannelsCreated | null> {
    try {
      // we will notify the workspace about the monitor creation with the bot tokken which is in WorkspaceProjectAuth Table.
      return await WorkspaceNotificationRuleService.createChannelsAndInviteUsersToChannelsBasedOnRules(
        {
          projectId: data.projectId,
          notificationFor: {
            monitorId: data.monitorId,
          },
          notificationRuleEventType: NotificationRuleEventType.Monitor,
          channelNameParts: WorkspaceChannelName.forNamedRecord({
            eventType: NotificationRuleEventType.Monitor,
            name: data.monitorName.toString(),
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
  public static async getMonitorCreateMessageBlocks(data: {
    monitorId: ObjectID;
    projectId: ObjectID;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const { monitorId, projectId } = data;

    const slackBlocks: WorkspaceMessageBlock[] =
      await SlackMonitorMessages.getMonitorCreateMessageBlocks({
        monitorId: monitorId,
        projectId: projectId!,
      });

    const microsoftTeamsBlocks: WorkspaceMessageBlock[] =
      await SlackMonitorMessages.getMonitorCreateMessageBlocks({
        monitorId: monitorId,
        projectId: projectId!,
      });

    const mattermostBlocks: WorkspaceMessageBlock[] =
      await SlackMonitorMessages.getMonitorCreateMessageBlocks({
        monitorId: monitorId,
        projectId: projectId!,
      });

    return [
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
    ];
  }
}
