import URL from "../../../../../Types/API/URL";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../../Types/ObjectID";
import {
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
  WorkspacePayloadDivider,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import ScheduledMaintenanceService from "../../../../Services/ScheduledMaintenanceService";
import SlackActionType from "../../../../Utils/Workspace/Slack/Actions/ActionTypes";
import CaptureSpan from "../../../Telemetry/CaptureSpan";

export interface WorkspaceScheduledMaintenanceActionState {
  isOngoing?: boolean | undefined;
  isEnded?: boolean | undefined;
}

export default class SlackScheduledMaintenanceMessages {
  /*
   * What follows a scheduled maintenance event's created message in a
   * channel: a divider, then the primary lifecycle actions - Mark as Ongoing,
   * Mark as Completed, View Event - and a two-item overflow menu (⋯) for
   * Add Note and Change State (Slack requires at least two options in an
   * overflow element).
   */
  @CaptureSpan()
  public static async getScheduledMaintenanceCreateMessageBlocks(data: {
    scheduledMaintenanceId: ObjectID;
    projectId: ObjectID;
    state?: WorkspaceScheduledMaintenanceActionState | undefined;
  }): Promise<Array<WorkspaceMessageBlock>> {
    if (!data.scheduledMaintenanceId) {
      throw new BadDataException("ScheduledMaintenance ID is required");
    }

    const value: string = data.scheduledMaintenanceId.toString();
    const isEnded: boolean = Boolean(data.state?.isEnded);
    const isOngoing: boolean = Boolean(data.state?.isOngoing);

    const eventLink: URL =
      await ScheduledMaintenanceService.getScheduledMaintenanceLinkInDashboard(
        data.projectId!,
        data.scheduledMaintenanceId!,
      );

    const dividerBlock: WorkspacePayloadDivider = {
      _type: "WorkspacePayloadDivider",
    };

    const buttons: Array<WorkspaceMessagePayloadButton> = [];

    if (!isEnded && !isOngoing) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "⌛ Mark as Ongoing",
        value: value,
        actionId: SlackActionType.MarkScheduledMaintenanceAsOngoing,
        isPrimary: true,
      });
    }

    if (!isEnded) {
      buttons.push({
        _type: "WorkspaceMessagePayloadButton",
        title: "✅ Mark as Completed",
        value: value,
        actionId: SlackActionType.MarkScheduledMaintenanceAsComplete,
        ...(isOngoing ? { isPrimary: true } : {}),
      });
    }

    buttons.push({
      _type: "WorkspaceMessagePayloadButton",
      title: "🔗 View Event",
      url: eventLink,
      value: value,
      actionId: SlackActionType.ViewScheduledMaintenance,
    });

    const menuButtons: Array<WorkspaceMessagePayloadButton> = [
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "📄 Add Note",
        value: value,
        actionId: SlackActionType.ViewAddScheduledMaintenanceNote,
      },
      {
        _type: "WorkspaceMessagePayloadButton",
        title: "➡️ Change State",
        value: value,
        actionId: SlackActionType.ViewChangeScheduledMaintenanceState,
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
