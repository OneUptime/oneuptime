import URL from "../../../../../Types/API/URL";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../../Types/ObjectID";
import {
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
  WorkspacePayloadDivider,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import IncidentEpisodeService from "../../../../Services/IncidentEpisodeService";
import SlackActionType from "../../../../Utils/Workspace/Slack/Actions/ActionTypes";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import { WorkspaceRecordActionState } from "../../WorkspaceIncidentActions";

export default class SlackIncidentEpisodeMessages {
  /*
   * What follows an incident episode's created message in a channel: a
   * divider, then the primary responder actions - Acknowledge, Resolve, Add
   * Note, View - and an overflow menu (⋯) for secondary actions (Execute
   * On-Call Policy, Change Episode State), matching WorkspaceIncidentActions.
   */
  @CaptureSpan()
  public static async getIncidentEpisodeCreateMessageBlocks(data: {
    incidentEpisodeId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
  }): Promise<Array<WorkspaceMessageBlock>> {
    if (!data.incidentEpisodeId) {
      throw new BadDataException("Incident Episode ID is required");
    }

    const value: string = data.incidentEpisodeId.toString();
    const isResolved: boolean = Boolean(data.state?.isResolved);
    const isAcknowledged: boolean = Boolean(data.state?.isAcknowledged);

    const episodeLink: URL =
      await IncidentEpisodeService.getEpisodeLinkInDashboard(
        data.projectId!,
        data.incidentEpisodeId!,
      );

    const dividerBlock: WorkspacePayloadDivider = {
      _type: "WorkspacePayloadDivider",
    };

    const buttons: Array<WorkspaceMessagePayloadButton> = [];

    if (!isResolved && !isAcknowledged) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "👀 Acknowledge Episode",
        value: value,
        actionId: SlackActionType.AcknowledgeIncidentEpisode,
        isPrimary: true,
      });
    }

    if (!isResolved) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "✅ Resolve Episode",
        value: value,
        actionId: SlackActionType.ResolveIncidentEpisode,
        ...(isAcknowledged ? { isPrimary: true } : {}),
      });
    }

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "📄 Add Note",
      value: value,
      actionId: SlackActionType.ViewAddIncidentEpisodeNote,
    });

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "🔗 View Episode",
      url: episodeLink,
      value: value,
      actionId: SlackActionType.ViewIncidentEpisode,
    });

    const menuButtons: Array<WorkspaceMessagePayloadButton> = [
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "📞 Execute On-Call Policy",
        value: value,
        actionId: SlackActionType.ViewExecuteIncidentEpisodeOnCallPolicy,
      },
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "➡️ Change Episode State",
        value: value,
        actionId: SlackActionType.ViewChangeIncidentEpisodeState,
      },
    ];

    const workspacePayloadButtons: WorkspacePayloadButtons = {
      _type: "WorkspacePayloadButtons",
      buttons: buttons,
      menuButtons: menuButtons,
    };

    return [dividerBlock, workspacePayloadButtons];
  }
}
