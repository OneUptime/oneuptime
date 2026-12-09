import {
  SLACK_NOT_CONNECTED_ERRORS,
  SLACK_UNAVAILABLE_ERRORS,
  SLACK_WORKSPACE_NOT_ADDED_ERROR,
} from "./Slack/SlackChannelMembers";
import SlackRefusal from "./Slack/SlackRefusal";
import MicrosoftTeamsRefusal, {
  MicrosoftTeamsAnswer,
} from "./MicrosoftTeams/MicrosoftTeamsRefusal";
import MattermostRefusal, {
  MattermostAnswer,
} from "./Mattermost/MattermostRefusal";
import MatrixRefusal, { MatrixAnswer } from "./Matrix/MatrixRefusal";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import WorkspaceRefusal, {
  MATRIX_FORBIDDEN_REFUSAL,
  MATRIX_NOT_CONNECTED_REFUSAL,
  MATRIX_NOT_FOUND_REFUSAL,
  MATTERMOST_CHANNEL_ARCHIVED_REFUSAL,
  MATTERMOST_NOT_CONNECTED_REFUSAL,
  MICROSOFT_TEAMS_APP_DISABLED_REFUSAL,
  MICROSOFT_TEAMS_APP_NOT_IN_TEAM_REFUSAL,
  MICROSOFT_TEAMS_BLOCKED_BY_USER_REFUSAL,
  MICROSOFT_TEAMS_MISSING_PERMISSION_REFUSAL,
  MICROSOFT_TEAMS_NOT_CONNECTED_REFUSAL,
  MICROSOFT_TEAMS_NOT_FOUND_REFUSAL,
  MatrixRefusalFamily,
  MattermostRefusalFamily,
  MicrosoftTeamsRefusalFamily,
} from "../../../Utils/Workspace/WorkspaceRefusal";

/*
 * WHAT A REFUSED POST SAYS: THAT THE PROJECT'S CONNECTION NO LONGER TAKES
 * POSTS, OR THAT ONE CHANNEL DOESN'T (#12939).
 *
 * Slack answers a refused call with a code. Of those:
 *
 *   - the connection's: the app was uninstalled or its token revoked or
 *     expired (SLACK_NOT_CONNECTED_ERRORS: token_revoked, invalid_auth,
 *     account_inactive, missing_scope, ...). Every post fails until a
 *     Project Admin connects Slack again;
 *   - one channel's: archived (is_archived), deleted or out of the bot's
 *     sight (channel_not_found), without the bot (not_in_channel), or in a
 *     workspace of an Enterprise organization OneUptime is no longer added
 *     to (team_access_not_granted) - the connection still works in the
 *     organization's other workspaces (SlackChannelMembers);
 *   - neither: Slack could not answer now (SLACK_UNAVAILABLE_ERRORS, an
 *     HTTP 5xx or 429), and any code not listed. Nothing is marked for it.
 *
 * Microsoft Teams answers with an HTTP status and a code: a 401 from
 * Microsoft Graph, or a 403 that is no single conversation's - the app
 * turned off by a Teams admin (BotDisabledByAdmin), a permission it lacks -
 * is the connection's; a team the app is not in, a chat whose person
 * blocked the bot, a channel that is gone (404) is that channel's.
 * Microsoft Entra refusing the server's own app credentials (AADSTS7000222:
 * its client secret expired) is neither: it stops every project at once,
 * and is the server's to put right (#12944), not each project's to
 * reconnect. So is the Bot Framework refusing the bot itself, with a 401
 * or BotNotRegistered (#13054): every project posts as the one bot the
 * server's settings name, so it is the server's app's (App), which
 * OneUptime Health says, and no project's connection is marked for it.
 *
 * Mattermost answers with an HTTP status and the id of its error
 * (#13055): a 401 - the bot's access token revoked, the bot account
 * deactivated - is the connection's; an archived channel, a 403 (a private
 * channel the bot is not in, a team it was taken out of) or a 404 (a
 * channel deleted) is that channel's. Mattermost not answering now - a
 * 429, a 5xx, no answer at all - marks nothing, as for Slack. Each project
 * connects a bot of its own, so no refusal is the server's.
 *
 * Anything else: nothing, as before.
 */

export enum WorkspacePostRefusalScope {
  // The project's connection: every post through it fails.
  Connection = "connection",
  // One channel or chat: the connection still works elsewhere.
  Channel = "channel",
  // The server's own app: every project's posts fail, and no project can put it right (#13054).
  App = "app",
}

export interface WorkspacePostRefusal {
  scope: WorkspacePostRefusalScope;
  // The workspace's own words for it: "token_revoked", "403 BotDisabledByAdmin".
  code: string;
}

// Slack's answers that mean one channel took no post.
export const SLACK_CHANNEL_REFUSED_ERRORS: ReadonlyArray<string> = [
  "channel_not_found",
  "is_archived",
  "not_in_channel",
  SLACK_WORKSPACE_NOT_ADDED_ERROR,
];

// Microsoft Teams' refusals that mean the connection no longer takes posts.
const MICROSOFT_TEAMS_CONNECTION_REFUSALS: ReadonlyArray<MicrosoftTeamsRefusalFamily> =
  [
    MICROSOFT_TEAMS_NOT_CONNECTED_REFUSAL,
    MICROSOFT_TEAMS_APP_DISABLED_REFUSAL,
    MICROSOFT_TEAMS_MISSING_PERMISSION_REFUSAL,
  ];

// And those that mean one team, channel or chat took no post.
const MICROSOFT_TEAMS_CHANNEL_REFUSALS: ReadonlyArray<MicrosoftTeamsRefusalFamily> =
  [
    MICROSOFT_TEAMS_APP_NOT_IN_TEAM_REFUSAL,
    MICROSOFT_TEAMS_BLOCKED_BY_USER_REFUSAL,
    MICROSOFT_TEAMS_NOT_FOUND_REFUSAL,
  ];

// Mattermost refusing the bot's token: revoked, or the bot deactivated (#13055).
const MATTERMOST_NOT_CONNECTED_STATUS: number = 401;

// Mattermost refusing the bot a channel (403), or having no such channel (404).
const MATTERMOST_CHANNEL_REFUSED_STATUSES: ReadonlyArray<number> = [403, 404];

// Microsoft Entra's own error codes: "AADSTS7000222".
const ENTRA_ERROR: RegExp = /AADSTS\d+/;

// MSAL's errors, thrown when the server's app could not get a token at all.
const TOKEN_ERROR_NAMES: ReadonlyArray<string> = [
  "AuthError",
  "ServerError",
  "ClientAuthError",
  "ClientConfigurationError",
  "InteractionRequiredAuthError",
];

// The longest code kept: the column holds 500 characters, with the channel's name.
const MAX_CODE_LENGTH: number = 200;

const getMessage: (error: unknown) => string = (error: unknown): string => {
  if (typeof error === "string") {
    return error;
  }

  if (error && typeof error === "object") {
    const message: unknown = (error as { message?: unknown }).message;

    return typeof message === "string" ? message : "";
  }

  return "";
};

export default class WorkspacePostRefusalUtil {
  // What a Slack code says, or null when it says nothing about the connection or a channel.
  public static ofSlackCode(
    code: string | null | undefined,
  ): WorkspacePostRefusal | null {
    const slackCode: string = (code || "").trim();

    if (
      !slackCode ||
      SLACK_UNAVAILABLE_ERRORS.includes(slackCode) ||
      slackCode.startsWith("http_")
    ) {
      return null;
    }

    // Checked first: it is one of the not-connected answers too.
    if (SLACK_CHANNEL_REFUSED_ERRORS.includes(slackCode)) {
      return {
        scope: WorkspacePostRefusalScope.Channel,
        code: slackCode,
      };
    }

    if (SLACK_NOT_CONNECTED_ERRORS.includes(slackCode)) {
      return {
        scope: WorkspacePostRefusalScope.Connection,
        code: slackCode,
      };
    }

    return null;
  }

  // What a Slack call that failed says: by the code it carries (SlackRefusal).
  public static ofSlack(error: unknown): WorkspacePostRefusal | null {
    return WorkspacePostRefusalUtil.ofSlackCode(SlackRefusal.getCode(error));
  }

  // What a Microsoft Teams call that failed says.
  public static ofMicrosoftTeams(error: unknown): WorkspacePostRefusal | null {
    const name: unknown =
      error && typeof error === "object"
        ? (error as { name?: unknown }).name
        : undefined;

    // The server's own app credentials: not one project's connection (#12944).
    if (
      (typeof name === "string" && TOKEN_ERROR_NAMES.includes(name)) ||
      ENTRA_ERROR.test(getMessage(error))
    ) {
      return null;
    }

    const answer: MicrosoftTeamsAnswer | null =
      MicrosoftTeamsRefusal.getAnswer(error);

    if (answer?.message && ENTRA_ERROR.test(answer.message)) {
      return null;
    }

    /*
     * OneUptime's own exceptions carry no answer: the roster's refusal of
     * a team the app is not in is said in their words, which the family
     * reads too (MICROSOFT_TEAMS_ROSTER_WORDS).
     */
    const family: MicrosoftTeamsRefusalFamily | undefined =
      WorkspaceRefusal.getMicrosoftTeamsFamily({
        statusCode: answer?.statusCode,
        code: answer?.code,
        message: answer?.message || getMessage(error),
      });

    if (!family) {
      return null;
    }

    /*
     * The Bot Framework refusing the bot itself - a 401, BotNotRegistered:
     * an app ID that is not the Azure Bot's, an Azure Bot deleted or of
     * another type - is the server's app's, whichever project's post found
     * it out (#13054). Microsoft Graph's 401, with the project's own token,
     * stays the connection's.
     */
    const scope: WorkspacePostRefusalScope | null =
      family === MICROSOFT_TEAMS_NOT_CONNECTED_REFUSAL &&
      MicrosoftTeamsRefusal.isBotFrameworkRefusal(error)
        ? WorkspacePostRefusalScope.App
        : MICROSOFT_TEAMS_CONNECTION_REFUSALS.includes(family)
          ? WorkspacePostRefusalScope.Connection
          : MICROSOFT_TEAMS_CHANNEL_REFUSALS.includes(family)
            ? WorkspacePostRefusalScope.Channel
            : null;

    if (!scope) {
      return null;
    }

    const code: string =
      [answer?.statusCode, answer?.code]
        .filter((part: number | string | undefined): boolean => {
          return part !== undefined && part !== "";
        })
        .join(" ") ||
      family.codes[0] ||
      "";

    return {
      scope: scope,
      code: code.substring(0, MAX_CODE_LENGTH),
    };
  }

  /*
   * What a Mattermost call that failed says (#13055): by its status, or by
   * its error's id where the status says less (WorkspaceRefusal
   * .getMattermostFamily) - an archived channel is a 400. In Mattermost's
   * own words: "401 api.context.session_expired.app_error".
   */
  public static ofMattermost(error: unknown): WorkspacePostRefusal | null {
    const answer: MattermostAnswer | null = MattermostRefusal.getAnswer(error);

    if (!answer) {
      return null;
    }

    const family: MattermostRefusalFamily | undefined =
      WorkspaceRefusal.getMattermostFamily(answer);

    const scope: WorkspacePostRefusalScope | null =
      answer.statusCode === MATTERMOST_NOT_CONNECTED_STATUS ||
      family === MATTERMOST_NOT_CONNECTED_REFUSAL
        ? WorkspacePostRefusalScope.Connection
        : MATTERMOST_CHANNEL_REFUSED_STATUSES.includes(answer.statusCode) ||
            family === MATTERMOST_CHANNEL_ARCHIVED_REFUSAL
          ? WorkspacePostRefusalScope.Channel
          : null;

    if (!scope) {
      return null;
    }

    const code: string = [String(answer.statusCode), answer.errorId]
      .filter((part: string): boolean => {
        return part !== "";
      })
      .join(" ");

    return {
      scope: scope,
      code: code.substring(0, MAX_CODE_LENGTH),
    };
  }

  public static ofMatrix(error: unknown): WorkspacePostRefusal | null {
    const answer: MatrixAnswer | null = MatrixRefusal.getAnswer(error);

    if (!answer) {
      return null;
    }

    const family: MatrixRefusalFamily | undefined =
      WorkspaceRefusal.getMatrixFamily(answer);

    const scope: WorkspacePostRefusalScope | null =
      answer.statusCode === 401 || family === MATRIX_NOT_CONNECTED_REFUSAL
        ? WorkspacePostRefusalScope.Connection
        : answer.statusCode === 403 ||
            answer.statusCode === 404 ||
            family === MATRIX_FORBIDDEN_REFUSAL ||
            family === MATRIX_NOT_FOUND_REFUSAL
          ? WorkspacePostRefusalScope.Channel
          : null;

    if (!scope) {
      return null;
    }

    const code: string = [String(answer.statusCode), answer.errcode]
      .filter((part: string): boolean => {
        return part !== "";
      })
      .join(" ");

    return {
      scope: scope,
      code: code.substring(0, MAX_CODE_LENGTH),
    };
  }

  // What a failed call of a workspace says, by its kind.
  public static of(data: {
    workspaceType: WorkspaceType;
    error: unknown;
  }): WorkspacePostRefusal | null {
    switch (data.workspaceType) {
      case WorkspaceType.Slack:
        return WorkspacePostRefusalUtil.ofSlack(data.error);
      case WorkspaceType.MicrosoftTeams:
        return WorkspacePostRefusalUtil.ofMicrosoftTeams(data.error);
      case WorkspaceType.Mattermost:
        return WorkspacePostRefusalUtil.ofMattermost(data.error);
      case WorkspaceType.Matrix:
        return WorkspacePostRefusalUtil.ofMatrix(data.error);
      default:
        return null;
    }
  }
}
