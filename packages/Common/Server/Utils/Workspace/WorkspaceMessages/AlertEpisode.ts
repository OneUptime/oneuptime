import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { WorkspaceMessageBlock } from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import SlackAlertEpisodeMessages from "../Slack/Messages/AlertEpisode";
import { WorkspaceRecordActionState } from "../WorkspaceIncidentActions";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceChannelName from "../../../../Utils/Workspace/WorkspaceChannelName";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../WorkspaceCreatedCardLines";

export default class AlertEpisodeWorkspaceMessages {
  @CaptureSpan()
  public static async createChannelsAndInviteUsersToChannels(data: {
    projectId: ObjectID;
    alertEpisodeId: ObjectID;
    episodeNumber: number;
    episodeNumberWithPrefix?: string;
    isPrivate?: boolean;
  }): Promise<WorkspaceChannelsCreated | null> {
    try {
      // we will notify the workspace about the alert episode creation with the bot tokken which is in WorkspaceProjectAuth Table.
      return await WorkspaceNotificationRuleService.createChannelsAndInviteUsersToChannelsBasedOnRules(
        {
          projectId: data.projectId,
          notificationFor: {
            alertEpisodeId: data.alertEpisodeId,
          },
          notificationRuleEventType: NotificationRuleEventType.AlertEpisode,
          channelNameParts: WorkspaceChannelName.forNumberedRecord({
            eventType: NotificationRuleEventType.AlertEpisode,
            number: data.episodeNumber,
            numberWithPrefix: data.episodeNumberWithPrefix,
          }),
          ...(data.isPrivate ? { isPrivate: true } : {}),
        },
      );
    } catch (err) {
      // log the error and continue.
      logger.error(
        "Error in AlertEpisode createChannelsAndInviteUsersToChannels",
      );
      logger.error(err);
      return null;
    }
  }

  @CaptureSpan()
  public static async getAlertEpisodeCreateMessageBlocks(data: {
    alertEpisodeId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
    /*
     * Who is on the record (WorkspaceCreatedCardLines, #13787): its lines
     * go under the divider. None when left out.
     */
    card?: WorkspaceCreatedCard | null | undefined;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const { alertEpisodeId, projectId, state } = data;

    const slackBlocks: WorkspaceMessageBlock[] =
      await SlackAlertEpisodeMessages.getAlertEpisodeCreateMessageBlocks({
        alertEpisodeId: alertEpisodeId,
        projectId: projectId!,
        state: state,
      });

    const microsoftTeamsBlocks: WorkspaceMessageBlock[] =
      await SlackAlertEpisodeMessages.getAlertEpisodeCreateMessageBlocks({
        alertEpisodeId: alertEpisodeId,
        projectId: projectId!,
        state: state,
      });

    const mattermostBlocks: WorkspaceMessageBlock[] =
      await SlackAlertEpisodeMessages.getAlertEpisodeCreateMessageBlocks({
        alertEpisodeId: alertEpisodeId,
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
