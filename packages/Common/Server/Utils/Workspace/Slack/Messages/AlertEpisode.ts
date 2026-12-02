import URL from "../../../../../Types/API/URL";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../../Types/ObjectID";
import {
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
  WorkspacePayloadDivider,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import AlertEpisodeService from "../../../../Services/AlertEpisodeService";
import SlackActionType from "../../../../Utils/Workspace/Slack/Actions/ActionTypes";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import { WorkspaceRecordActionState } from "../../WorkspaceIncidentActions";

export default class SlackAlertEpisodeMessages {
  /*
   * What follows an alert episode's created message in a channel: a divider,
   * then the primary responder actions - Acknowledge, Resolve, Add Note,
   * View - and an overflow menu (⋯) for secondary actions (Execute On-Call
   * Policy, Change Episode State), matching WorkspaceIncidentActions.
   */
  @CaptureSpan()
  public static async getAlertEpisodeCreateMessageBlocks(data: {
    alertEpisodeId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
  }): Promise<Array<WorkspaceMessageBlock>> {
    if (!data.alertEpisodeId) {
      throw new BadDataException("Alert Episode ID is required");
    }

    const value: string = data.alertEpisodeId.toString();
    const isResolved: boolean = Boolean(data.state?.isResolved);
    const isAcknowledged: boolean = Boolean(data.state?.isAcknowledged);

    const episodeLink: URL =
      await AlertEpisodeService.getEpisodeLinkInDashboard(
        data.projectId!,
        data.alertEpisodeId!,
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
        actionId: SlackActionType.AcknowledgeAlertEpisode,
        isPrimary: true,
      });
    }

    if (!isResolved) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "✅ Resolve Episode",
        value: value,
        actionId: SlackActionType.ResolveAlertEpisode,
        ...(isAcknowledged ? { isPrimary: true } : {}),
      });
    }

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "📄 Add Note",
      value: value,
      actionId: SlackActionType.ViewAddAlertEpisodeNote,
    });

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "🔗 View Episode",
      url: episodeLink,
      value: value,
      actionId: SlackActionType.ViewAlertEpisode,
    });

    const menuButtons: Array<WorkspaceMessagePayloadButton> = [
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "📞 Execute On-Call Policy",
        value: value,
        actionId: SlackActionType.ViewExecuteAlertEpisodeOnCallPolicy,
      },
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "➡️ Change Episode State",
        value: value,
        actionId: SlackActionType.ViewChangeAlertEpisodeState,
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
