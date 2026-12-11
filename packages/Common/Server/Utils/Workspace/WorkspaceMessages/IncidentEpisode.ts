import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { WorkspaceMessageBlock } from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import SlackIncidentEpisodeMessages from "../Slack/Messages/IncidentEpisode";
import { WorkspaceRecordActionState } from "../WorkspaceIncidentActions";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceChannelName from "../../../../Utils/Workspace/WorkspaceChannelName";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../WorkspaceCreatedCardLines";

export default class IncidentEpisodeWorkspaceMessages {
  @CaptureSpan()
  public static async createChannelsAndInviteUsersToChannels(data: {
    projectId: ObjectID;
    incidentEpisodeId: ObjectID;
    episodeNumber: number;
    episodeNumberWithPrefix?: string;
    isPrivate?: boolean;
  }): Promise<WorkspaceChannelsCreated | null> {
    try {
      // we will notify the workspace about the incident episode creation with the bot token which is in WorkspaceProjectAuth Table.
      return await WorkspaceNotificationRuleService.createChannelsAndInviteUsersToChannelsBasedOnRules(
        {
          projectId: data.projectId,
          notificationFor: {
            incidentEpisodeId: data.incidentEpisodeId,
          },
          notificationRuleEventType: NotificationRuleEventType.IncidentEpisode,
          channelNameParts: WorkspaceChannelName.forNumberedRecord({
            eventType: NotificationRuleEventType.IncidentEpisode,
            number: data.episodeNumber,
            numberWithPrefix: data.episodeNumberWithPrefix,
          }),
          ...(data.isPrivate ? { isPrivate: true } : {}),
        },
      );
    } catch (err) {
      // log the error and continue.
      logger.error(
        "Error in IncidentEpisode createChannelsAndInviteUsersToChannels",
      );
      logger.error(err);
      return null;
    }
  }

  @CaptureSpan()
  public static async getIncidentEpisodeCreateMessageBlocks(data: {
    incidentEpisodeId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
    /*
     * Who is on the record (WorkspaceCreatedCardLines, #13787): its lines
     * go under the divider. None when left out.
     */
    card?: WorkspaceCreatedCard | null | undefined;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const { incidentEpisodeId, projectId, state } = data;

    const slackBlocks: WorkspaceMessageBlock[] =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId: incidentEpisodeId,
        projectId: projectId!,
        state: state,
      });

    const microsoftTeamsBlocks: WorkspaceMessageBlock[] =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId: incidentEpisodeId,
        projectId: projectId!,
        state: state,
      });

    const mattermostBlocks: WorkspaceMessageBlock[] =
      await SlackIncidentEpisodeMessages.getIncidentEpisodeCreateMessageBlocks({
        incidentEpisodeId: incidentEpisodeId,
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
