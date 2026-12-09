import { DashboardClientUrl } from "../../EnvironmentConfig";
import URL from "../../../Types/API/URL";
import ObjectID from "../../../Types/ObjectID";
import SafeHtml from "../../../Types/SafeHtml";
import { formatEnglishTime } from "../../../Types/SetupHealth/SetupHealth";
import ProductBrandingText from "../ProductBrandingText";
import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "../../../Types/Workspace/WorkspaceType";

/*
 * WHAT A PROJECT'S OWNERS AND ADMINS ARE TOLD WHEN ITS SLACK, MICROSOFT
 * TEAMS OR MATTERMOST CONNECTION STOPS TAKING POSTS (#12939, #13055): once
 * each time it breaks (WorkspaceBrokenState claims the notice), with since
 * when, what the workspace said, what stops - the rules' posts - and the
 * page where it is connected again.
 */

// The project's settings page of each workspace, where it is connected.
const CONNECTION_PAGES: Readonly<Record<WorkspaceType, string>> = {
  [WorkspaceType.Slack]: "settings/slack-integration",
  [WorkspaceType.MicrosoftTeams]: "settings/microsoft-teams-integration",
  [WorkspaceType.Mattermost]: "settings/mattermost-integration",
  [WorkspaceType.Matrix]: "settings/matrix-integration",
};

export interface WorkspaceBrokenEmail {
  subject: string;
  // The message, as the HTML the owners' email places it in.
  html: string;
}

export default class WorkspaceBrokenNotice {
  /*
   * The project's page for the workspace, where it is connected again, or
   * null when the dashboard's address is not configured (no HOST).
   */
  public static getConnectionLink(data: {
    projectId: ObjectID;
    workspaceType: WorkspaceType;
  }): string | null {
    if (!DashboardClientUrl || !DashboardClientUrl.hostname?.toString()) {
      return null;
    }

    return URL.fromString(DashboardClientUrl.toString())
      .addRoute(
        `/${data.projectId.toString()}/${CONNECTION_PAGES[data.workspaceType]}`,
      )
      .toString();
  }

  public static getEmail(data: {
    projectId: ObjectID;
    projectName: string;
    workspaceType: WorkspaceType;
    brokenSince: Date;
    // What the workspace said: "token_revoked", "app_uninstalled".
    reason: string;
  }): WorkspaceBrokenEmail {
    const workspace: string = getWorkspaceTypeDisplayName(data.workspaceType);
    // The installation's own name, as every email names it.
    const productName: string = ProductBrandingText.getProductName();

    const link: string | null = WorkspaceBrokenNotice.getConnectionLink({
      projectId: data.projectId,
      workspaceType: data.workspaceType,
    });

    /*
     * What usually happened, and what to do first: a project connects
     * Mattermost with its own bot's access token (#13055), Slack and
     * Microsoft Teams by installing the app.
     */
    const cause: string =
      data.workspaceType === WorkspaceType.Mattermost ||
      data.workspaceType === WorkspaceType.Matrix
        ? `This usually means the access token of ${productName}'s bot was revoked in ${workspace}, or the bot account was deactivated. Create a new access token for the bot, then connect ${workspace} again in Project Settings > Workspace > ${workspace}`
        : `This usually means the ${productName} app was removed from ${workspace}, or its access was revoked. Connect ${workspace} again in Project Settings > Workspace > ${workspace}`;

    const parts: Array<string> = [
      SafeHtml.escape(
        `${workspace} has refused every post ${productName} makes for ${data.projectName} since ${formatEnglishTime(data.brokenSince.toISOString())}, so the incidents, alerts and other updates your notification rules post there don't arrive. Pages by SMS, phone call, push and email still go out.`,
      ),
      `${SafeHtml.escape(workspace)} said: ${SafeHtml.escape(data.reason)}`,
      SafeHtml.escape(
        `${cause}: the notification rules are kept, and post again once it is connected. ${productName} emails you once each time the connection stops working.`,
      ),
    ];

    if (link) {
      const escapedLink: string = SafeHtml.escape(link);

      parts.push(`<a href="${escapedLink}">${escapedLink}</a>`);
    }

    return {
      subject: `${workspace} stopped taking ${productName}'s posts for ${data.projectName}`,
      html: parts.join(" <br/> <br/> "),
    };
  }
}
