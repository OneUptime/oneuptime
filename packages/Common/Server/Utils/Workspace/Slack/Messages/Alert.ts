import URL from "../../../../../Types/API/URL";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../../Types/ObjectID";
import {
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
  WorkspacePayloadDivider,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import AlertService from "../../../../Services/AlertService";
import SlackActionType from "../../../../Utils/Workspace/Slack/Actions/ActionTypes";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import { WorkspaceRecordActionState } from "../../WorkspaceIncidentActions";

export default class SlackAlertMessages {
  /*
   * What follows an alert's created message in a channel: a divider, then
   * what responders press most - Acknowledge, Resolve, Add Note, View - and
   * an overflow menu (⋯) for secondary actions (Execute On-Call Policy,
   * Change Alert State), matching WorkspaceIncidentActions. Microsoft Teams
   * draws its card from the same blocks, with the menu as secondary overflow
   * actions.
   */
  @CaptureSpan()
  public static async getAlertCreateMessageBlocks(data: {
    alertId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceRecordActionState | undefined;
  }): Promise<Array<WorkspaceMessageBlock>> {
    if (!data.alertId) {
      throw new BadDataException("Alert ID is required");
    }

    const value: string = data.alertId.toString();
    const isResolved: boolean = Boolean(data.state?.isResolved);
    const isAcknowledged: boolean = Boolean(data.state?.isAcknowledged);

    const alertLink: URL = await AlertService.getAlertLinkInDashboard(
      data.projectId!,
      data.alertId!,
    );

    const dividerBlock: WorkspacePayloadDivider = {
      _type: "WorkspacePayloadDivider",
    };

    const buttons: Array<WorkspaceMessagePayloadButton> = [];

    if (!isResolved && !isAcknowledged) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "👀 Acknowledge Alert",
        value: value,
        actionId: SlackActionType.AcknowledgeAlert,
        isPrimary: true,
      });
    }

    if (!isResolved) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "✅ Resolve Alert",
        value: value,
        actionId: SlackActionType.ResolveAlert,
        ...(isAcknowledged ? { isPrimary: true } : {}),
      });
    }

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "📄 Add Note",
      value: value,
      actionId: SlackActionType.ViewAddAlertNote,
    });

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "🔗 View Alert",
      url: alertLink,
      value: value,
      actionId: SlackActionType.ViewAlert,
    });

    /*
     * Secondary actions tucked into the overflow menu (⋯): Execute On-Call
     * Policy (named as in the Dashboard feed Actions menu) and Change Alert
     * State. Slack requires at least 2 options in an overflow menu.
     */
    const menuButtons: Array<WorkspaceMessagePayloadButton> = [
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "📞 Execute On-Call Policy",
        value: value,
        actionId: SlackActionType.ViewExecuteAlertOnCallPolicy,
      },
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "➡️ Change Alert State",
        value: value,
        actionId: SlackActionType.ViewChangeAlertState,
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
