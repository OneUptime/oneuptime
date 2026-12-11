import ObjectID from "../../../../Types/ObjectID";
import NotificationRuleEventType from "../../../../Types/Workspace/NotificationRules/EventType";
import { WorkspaceMessageBlock } from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleService, {
  MessageBlocksByWorkspaceType,
  WorkspaceChannelsCreated,
} from "../../../Services/WorkspaceNotificationRuleService";
import logger from "../../Logger";
import SlackIncidentMessages from "../Slack/Messages/Incident";
import { WorkspaceRecordActionState } from "../WorkspaceIncidentActions";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import WorkspaceChannelName from "../../../../Utils/Workspace/WorkspaceChannelName";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../WorkspaceCreatedCardLines";

export default class IncidentWorkspaceMessages {
  @CaptureSpan()
  public static async createChannelsAndInviteUsersToChannels(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    incidentNumber: number;
    incidentNumberWithPrefix?: string;
    isPrivate?: boolean;
  }): Promise<WorkspaceChannelsCreated | null> {
    try {
      // we will notify the workspace about the incident creation with the bot tokken which is in WorkspaceProjectAuth Table.
      return await WorkspaceNotificationRuleService.createChannelsAndInviteUsersToChannelsBasedOnRules(
        {
          projectId: data.projectId,
          notificationFor: {
            incidentId: data.incidentId,
          },
          notificationRuleEventType: NotificationRuleEventType.Incident,
          channelNameParts: WorkspaceChannelName.forNumberedRecord({
            eventType: NotificationRuleEventType.Incident,
            number: data.incidentNumber,
            numberWithPrefix: data.incidentNumberWithPrefix,
          }),
          ...(data.isPrivate ? { isPrivate: true } : {}),
        },
      );
    } catch (err) {
      // log the error and continue.
      logger.error(err);
      return null;
    }
  }

  @CaptureSpan()
  public static async getIncidentCreateMessageBlocks(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
    /*
     * Who is on the record (WorkspaceCreatedCardLines, #13787): its lines
     * go under the divider. None when left out.
     */
    card?: WorkspaceCreatedCard | null | undefined;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const { incidentId, projectId, state } = data;

    const slackBlocks: WorkspaceMessageBlock[] =
      await SlackIncidentMessages.getIncidentCreateMessageBlocks({
        incidentId: incidentId,
        projectId: projectId!,
        state: state,
      });

    const microsoftTeamsBlocks: WorkspaceMessageBlock[] =
      await SlackIncidentMessages.getIncidentCreateMessageBlocks({
        incidentId: incidentId,
        projectId: projectId!,
        state: state,
      });

    const mattermostBlocks: WorkspaceMessageBlock[] =
      await SlackIncidentMessages.getIncidentCreateMessageBlocks({
        incidentId: incidentId,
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
