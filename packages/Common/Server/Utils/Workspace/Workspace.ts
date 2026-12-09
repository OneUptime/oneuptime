import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "../../../Types/Workspace/WorkspaceType";
import WorkspaceBase, {
  WorkspaceChannel,
  WorkspaceSendMessageResponse,
} from "./WorkspaceBase";
import SlackWorkspace from "./Slack/Slack";
import SlackUserNames from "./Slack/SlackUserNames";
import MicrosoftTeamsUtil from "./MicrosoftTeams/MicrosoftTeams";
import MattermostUtil from "./Mattermost/Mattermost";
import MatrixUtil from "./Matrix/Matrix";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { MarkdownText, mdText } from "../../../Utils/Markdown/FeedMarkdown";
import { leadWithAuthorMarkdown } from "../../../Utils/Markdown/FeedLead";
import WorkspaceMessagePayload, {
  WorkspacePayloadMarkdown,
  WorkspacePayloadMention,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import logger, { LogAttributes } from "../Logger";
import WorkspaceProjectAuthTokenService from "../../Services/WorkspaceProjectAuthTokenService";
import WorkspaceProjectAuthToken, {
  SlackMiscData,
} from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import { MessageBlocksByWorkspaceType } from "../../Services/WorkspaceNotificationRuleService";
import WorkspaceUserAuthToken from "../../../Models/DatabaseModels/WorkspaceUserAuthToken";
import WorkspaceUserAuthTokenService from "../../Services/WorkspaceUserAuthTokenService";
import UserService from "../../Services/UserService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import OneUptimeDate from "../../../Types/Date";
import PromptText from "../../../Utils/AI/PromptText";
import BlockedProjectNotifications from "../Notification/BlockedProjectNotifications";
import WorkspaceDeliveryMetrics from "./WorkspaceDeliveryMetrics";
import WorkspaceBrokenState, {
  WorkspacePostOutcome,
} from "./WorkspaceBrokenState";
import ProductBrandingText from "../ProductBrandingText";

export interface WorkspaceChannelMessage {
  messageId: string;
  text: string;
  userId?: string;
  username?: string;
  timestamp: Date;
  isBot: boolean;
}

export default class WorkspaceUtil {
  @CaptureSpan()
  public static async getMessageBlocksByMarkdown(data: {
    projectId: ObjectID;
    /*
     * Who did what the message says, as a OneUptime user id: their name
     * leads it, as the Dashboard's feed puts it before the same sentence -
     * after the emoji every line opens with, the verb in lower case: "👤
     * Valeria Mustafaeva added Deane Looi as Responder" (FeedLead). Never
     * the person the message is about: that line is led by whoever added
     * Deane.
     */
    userId: ObjectID | undefined;
    /*
     * The project API key that did it, when no person did
     * (Utils/Feed/FeedApiKeyActor): its name leads the message instead,
     * "Jira Automation (API key) ...", as the feed names it.
     */
    apiKeyName?: string | undefined;
    markdown: string;
    /*
     * What a workspace is sent, where it is not `markdown`: a message
     * that names somebody as each workspace knows them (issue #7549).
     */
    markdownByWorkspaceType?:
      | Partial<Record<WorkspaceType, string>>
      | undefined;
    /*
     * The people a workspace's own line mentions on purpose, as it writes
     * them (WorkspacePayloadMarkdown.mentions, issue #7968). Only with that
     * workspace's own line: the shared one mentions nobody.
     */
    mentionsByWorkspaceType?:
      | Partial<Record<WorkspaceType, Array<WorkspacePayloadMention>>>
      | undefined;
    /*
     * The workspaces the message is said for - those it is posted in - in
     * the order of every workspace. Left out, every workspace. The
     * author's name is looked up in each one said for: who they are there,
     * or their OneUptime name.
     */
    workspaceTypes?: Array<WorkspaceType> | undefined;
  }): Promise<Array<MessageBlocksByWorkspaceType>> {
    const workspaceTypes: Array<WorkspaceType> =
      this.getAllWorkspaceTypes().filter(
        (workspaceType: WorkspaceType): boolean => {
          return (
            !data.workspaceTypes || data.workspaceTypes.includes(workspaceType)
          );
        },
      );

    const messageBlocksByWorkspaceType: Array<MessageBlocksByWorkspaceType> =
      [];

    for (const workspaceType of workspaceTypes) {
      // Markdown: the author's name is placed as text (getUserStringForWorkspace).
      let authorMarkdown: string = "";

      if (data.userId) {
        authorMarkdown = await this.getUserStringForWorkspace({
          userId: data.userId,
          projectId: data.projectId,
          workspaceType: workspaceType,
        });
      } else {
        authorMarkdown = this.getApiKeyStringForWorkspace(data.apiKeyName);
      }

      const ownMarkdown: string | undefined =
        data.markdownByWorkspaceType?.[workspaceType];
      const mentions: Array<WorkspacePayloadMention> =
        ownMarkdown !== undefined
          ? data.mentionsByWorkspaceType?.[workspaceType] || []
          : [];

      messageBlocksByWorkspaceType.push({
        workspaceType: workspaceType,
        messageBlocks: [
          {
            _type: "WorkspacePayloadMarkdown",
            text: leadWithAuthorMarkdown({
              authorMarkdown: authorMarkdown,
              markdown: ownMarkdown ?? data.markdown,
            }),
            ...(mentions.length > 0 ? { mentions: mentions } : {}),
          } as WorkspacePayloadMarkdown,
        ],
      });
    }

    return messageBlocksByWorkspaceType;
  }

  /*
   * The "who did this" prefix of a message a project API key's change
   * posts: the key's name, as its owner typed it - placed as text, so it
   * reads as typed and is no link or mention - and what it is. Nothing
   * without a name.
   */
  public static getApiKeyStringForWorkspace(
    apiKeyName: string | undefined,
  ): string {
    const name: string = (apiKeyName || "").trim();

    if (!name) {
      return "";
    }

    return mdText`${name} (API key) `.toString();
  }

  /*
   * The "who did this" prefix of a workspace message: `@name ` when the user
   * linked their account in that workspace, their OneUptime name otherwise.
   *
   * This must never throw. It runs before a message is posted anywhere, and a
   * failed lookup used to abort the whole post — for every workspace, not just
   * the one whose lookup failed. Microsoft Teams made that the common case:
   * Graph's GET /users/{id} needs the User.Read.All application permission,
   * which OneUptime does not ask for, so every note (a note always carries its
   * author) from a user who had linked Teams was dropped from the incident and
   * alert channels of Slack and Teams alike.
   */
  @CaptureSpan()
  public static async getUserStringForWorkspace(data: {
    // this is oneuptime user id.
    userId: ObjectID;
    projectId: ObjectID;
    workspaceType: WorkspaceType;
  }): Promise<string> {
    let workspaceUsername: string | null = null;

    try {
      const workspaceUserToken: WorkspaceUserAuthToken | null =
        await WorkspaceUserAuthTokenService.getUserAuth({
          userId: data.userId,
          workspaceType: data.workspaceType,
          projectId: data.projectId,
        });

      if (workspaceUserToken && workspaceUserToken.workspaceUserId) {
        workspaceUsername = await this.getWorkspaceUsernameForUserToken({
          workspaceUserToken: workspaceUserToken,
          workspaceType: data.workspaceType,
          projectId: data.projectId,
        });
      }
    } catch (err) {
      logger.warn(
        `Could not resolve the ${data.workspaceType} username of the user. Falling back to their OneUptime name.`,
        { projectId: data.projectId?.toString() },
      );
      logger.warn(err, { projectId: data.projectId?.toString() });
    }

    /*
     * A Slack or Teams display name is the user's own to set, and it heads a
     * Markdown message: placed as text (mdText), so it reads as typed and
     * cannot become a link, an image or a mention of somebody else.
     */
    if (workspaceUsername) {
      return mdText`@${workspaceUsername} `.toString();
    }

    try {
      const userMarkdown: MarkdownText =
        await UserService.getUserMarkdownString({
          userId: data.userId,
          projectId: data.projectId,
        });

      return userMarkdown.isEmpty() ? "" : mdText`${userMarkdown} `.toString();
    } catch (err) {
      logger.warn("Could not resolve the OneUptime name of the user.", {
        projectId: data.projectId?.toString(),
      });
      logger.warn(err, { projectId: data.projectId?.toString() });
      return "";
    }
  }

  private static async getWorkspaceUsernameForUserToken(data: {
    workspaceUserToken: WorkspaceUserAuthToken;
    workspaceType: WorkspaceType;
    projectId: ObjectID;
  }): Promise<string | null> {
    /*
     * Teams: use the display name captured when the user linked their account
     * (it came from Graph's /me with their own delegated token). Reading it
     * back later through /users/{id} needs User.Read.All, which the app token
     * does not have.
     */
    if (data.workspaceType === WorkspaceType.MicrosoftTeams) {
      const displayName: unknown =
        data.workspaceUserToken.miscData?.["displayName"];

      if (typeof displayName === "string" && displayName.trim()) {
        return displayName.trim();
      }
    }

    /*
     * Mattermost: the username the account had when it was connected
     * (MattermostAPI), so a message is not held up asking the server.
     */
    if (data.workspaceType === WorkspaceType.Mattermost) {
      const username: unknown = data.workspaceUserToken.miscData?.["username"];

      if (typeof username === "string" && username.trim()) {
        return username.trim();
      }
    }

    if (data.workspaceType === WorkspaceType.Matrix) {
      const displayName: unknown =
        data.workspaceUserToken.miscData?.["displayName"];

      if (typeof displayName === "string" && displayName.trim()) {
        return displayName.trim();
      }

      if (data.workspaceUserToken.workspaceUserId?.trim()) {
        return data.workspaceUserToken.workspaceUserId.trim();
      }
    }

    const askWorkspace: () => Promise<string | null> = async (): Promise<
      string | null
    > => {
      const projectAuthToken: WorkspaceProjectAuthToken | null =
        await WorkspaceProjectAuthTokenService.getProjectAuth({
          projectId: data.projectId,
          workspaceType: data.workspaceType,
        });

      if (!projectAuthToken || !projectAuthToken.authToken) {
        return null;
      }

      return await this.getUserNameFromWorkspace({
        userId: data.workspaceUserToken.workspaceUserId!,
        workspaceType: data.workspaceType,
        authToken: projectAuthToken.authToken,
        projectId: data.projectId,
      });
    };

    /*
     * Slack: the name Slack gave the account, asked of Slack once in a
     * while rather than before every message (SlackUserNames, #12477).
     */
    if (data.workspaceType === WorkspaceType.Slack) {
      return await SlackUserNames.get({
        projectId: data.projectId,
        slackUserId: data.workspaceUserToken.workspaceUserId!,
        lookUp: askWorkspace,
      });
    }

    return await askWorkspace();
  }

  @CaptureSpan()
  public static getAllWorkspaceTypes(): Array<WorkspaceType> {
    const workspaceTypes: Array<WorkspaceType> = [];

    for (const workspaceType in WorkspaceType) {
      workspaceTypes.push(workspaceType as WorkspaceType);
    }

    return workspaceTypes;
  }

  @CaptureSpan()
  public static getWorkspaceTypeUtil(
    workspaceType: WorkspaceType,
  ): typeof WorkspaceBase {
    if (workspaceType === WorkspaceType.Slack) {
      return SlackWorkspace;
    }

    if (workspaceType === WorkspaceType.MicrosoftTeams) {
      return MicrosoftTeamsUtil;
    }

    if (workspaceType === WorkspaceType.Mattermost) {
      return MattermostUtil;
    }

    if (workspaceType === WorkspaceType.Matrix) {
      return MatrixUtil;
    }

    throw new BadDataException(
      `Workspace type ${workspaceType} is not supported`,
    );
  }

  @CaptureSpan()
  public static async getUserNameFromWorkspace(data: {
    userId: string;
    workspaceType: WorkspaceType;
    authToken: string;
    projectId: ObjectID;
  }): Promise<string | null> {
    const userName: string | null = await WorkspaceUtil.getWorkspaceTypeUtil(
      data.workspaceType,
    ).getUsernameFromUserId({
      userId: data.userId,
      authToken: data.authToken,
      projectId: data.projectId,
    });

    return userName;
  }

  @CaptureSpan()
  public static async postMessageToAllWorkspaceChannelsAsBot(data: {
    projectId: ObjectID;
    messagePayloadsByWorkspace: Array<WorkspaceMessagePayload>;
  }): Promise<Array<WorkspaceSendMessageResponse>> {
    const workspaceLogAttributes: LogAttributes = {
      projectId: data.projectId?.toString(),
    };

    logger.debug(
      "postToWorkspaceChannels called with data:",
      workspaceLogAttributes,
    );
    logger.debug(JSON.stringify(data, null, 2), workspaceLogAttributes);

    const responses: Array<WorkspaceSendMessageResponse> = [];

    /*
     * A project a master admin blocked posts nothing as its bot
     * (BlockedProjectNotifications): answered as a project with no
     * workspace connected is, one empty answer per payload, which says why
     * (notSentReason). Each channel a payload names is not sent, for the
     * platform's operator (WorkspaceDeliveryMetrics).
     */
    if (await BlockedProjectNotifications.isBlocked(data.projectId)) {
      const blockedReason: string =
        BlockedProjectNotifications.getNotSentReason("Workspace message");

      logger.debug(blockedReason, workspaceLogAttributes);

      return data.messagePayloadsByWorkspace.map(
        (payload: WorkspaceMessagePayload): WorkspaceSendMessageResponse => {
          WorkspaceDeliveryMetrics.recordChannelPostsNotSent({
            workspaceType: payload.workspaceType,
            payload: payload,
          });

          return {
            workspaceType: payload.workspaceType,
            threads: [],
            notSentReason: blockedReason,
          };
        },
      );
    }

    // How each post went, for the connections and the rules (#12939).
    const outcomes: Array<WorkspacePostOutcome> = [];

    for (const messagePayloadByWorkspace of data.messagePayloadsByWorkspace) {
      const workspaceType: WorkspaceType =
        messagePayloadByWorkspace.workspaceType;

      /*
       * One destination failing outright (a Teams rule with no team picked,
       * a revoked token, a failed token read) must not stop the payloads after
       * it or make an earlier post look failed: each payload is a different
       * channel, often in a different workspace (#9094).
       */
      /*
       * The connection posted with, and what the post answered or threw:
       * written on the connection and on the rules whose channels they were
       * once every post of the message is made (WorkspaceBrokenState,
       * #12939).
       */
      let projectAuthToken: WorkspaceProjectAuthToken | null = null;
      let sent: WorkspaceSendMessageResponse | null = null;
      let hasThrown: boolean = false;
      let thrown: unknown = undefined;

      try {
        projectAuthToken =
          await WorkspaceProjectAuthTokenService.getProjectAuth({
            projectId: data.projectId,
            workspaceType: workspaceType,
          });

        if (!projectAuthToken) {
          responses.push({
            workspaceType: workspaceType,
            threads: [],
            notSentReason: WorkspaceUtil.getCannotPostAsBotReason({
              workspaceType: workspaceType,
              isConnected: false,
            }),
          });

          continue;
        }

        let botUserId: string | undefined = undefined;

        if (workspaceType === WorkspaceType.Slack) {
          botUserId = (projectAuthToken.miscData as SlackMiscData)?.botUserId;

          if (!botUserId) {
            responses.push({
              workspaceType: workspaceType,
              threads: [],
              notSentReason: WorkspaceUtil.getCannotPostAsBotReason({
                workspaceType: workspaceType,
                isConnected: true,
              }),
            });
            continue;
          }
        }

        if (!projectAuthToken.authToken) {
          responses.push({
            workspaceType: workspaceType,
            threads: [],
            notSentReason: WorkspaceUtil.getCannotPostAsBotReason({
              workspaceType: workspaceType,
              isConnected: true,
            }),
          });
          continue;
        }

        const result: WorkspaceSendMessageResponse =
          await WorkspaceUtil.getWorkspaceTypeUtil(workspaceType).sendMessage({
            userId: botUserId || "",
            authToken: projectAuthToken.authToken,
            projectId: data.projectId,
            workspaceMessagePayload: messagePayloadByWorkspace,
          });

        sent = result;
        responses.push(result);
      } catch (err) {
        hasThrown = true;
        thrown = err;

        logger.error(
          `Error posting message to ${workspaceType} as bot`,
          workspaceLogAttributes,
        );
        logger.error(err, workspaceLogAttributes);

        /*
         * What was thrown, readable whatever it is: Slack's and Microsoft
         * Graph's lookups throw their HTTP error response itself, which
         * String() wrote as "[object Object]" (WorkspaceBase), and a
         * workspace's refusal is said in OneUptime's words (describeError).
         */
        responses.push({
          workspaceType: workspaceType,
          threads: [],
          errors: [
            {
              channel: WorkspaceUtil.describePayloadDestination(
                messagePayloadByWorkspace,
              ),
              error:
                WorkspaceUtil.getWorkspaceTypeUtil(workspaceType).describeError(
                  err,
                ),
            },
          ],
        });
      }

      if (projectAuthToken && (sent || hasThrown)) {
        outcomes.push({
          workspaceType: workspaceType,
          connection: projectAuthToken,
          payload: messagePayloadByWorkspace,
          ...(sent ? { response: sent } : { thrown: thrown }),
        });
      }
    }

    // Never throws: what was posted stands whatever it does.
    if (outcomes.length > 0) {
      await WorkspaceBrokenState.recordPosts({
        projectId: data.projectId,
        posts: outcomes,
      });
    }

    logger.debug(
      "Message posted to workspace channels successfully",
      workspaceLogAttributes,
    );
    logger.debug("Returning thread IDs", workspaceLogAttributes);
    logger.debug(JSON.stringify(responses, null, 2), workspaceLogAttributes);

    return responses;
  }

  /*
   * Why nothing is posted as the project's bot in a workspace: the project
   * is not connected to it, or its connection has nothing OneUptime can
   * post with (no bot user, no token), which reconnecting gives it.
   */
  public static getCannotPostAsBotReason(data: {
    workspaceType: WorkspaceType;
    isConnected: boolean;
  }): string {
    const workspace: string = getWorkspaceTypeDisplayName(data.workspaceType);

    if (!data.isConnected) {
      return `This project is not connected to ${workspace}. Please ask a Project Admin to connect ${workspace} in Project Settings > Workspace > ${workspace}.`;
    }

    return `${ProductBrandingText.getProductName()} cannot post in ${workspace} with this project's connection. Please ask a Project Admin to reconnect ${workspace} in Project Settings > Workspace > ${workspace}.`;
  }

  // The destination a payload was addressed to, for error logs.
  public static describePayloadDestination(
    payload: WorkspaceMessagePayload,
  ): WorkspaceChannel {
    const destination: string =
      payload.channelIds?.[0] ||
      payload.channelNames?.[0] ||
      payload.chatIds?.[0] ||
      "";

    const channel: WorkspaceChannel = {
      id: payload.channelIds?.[0] || payload.chatIds?.[0] || "",
      name: destination,
      workspaceType: payload.workspaceType,
    };

    if (payload.teamId) {
      channel.teamId = payload.teamId;
    }

    return channel;
  }

  @CaptureSpan()
  public static async postToWorkspaceChannels(data: {
    workspaceUserId: string;
    projectOrUserAuthTokenForWorkspace: string;
    workspaceType: WorkspaceType;
    workspaceMessagePayload: WorkspaceMessagePayload;
    projectId: ObjectID;
  }): Promise<WorkspaceSendMessageResponse> {
    const postLogAttributes: LogAttributes = {
      projectId: data.projectId?.toString(),
    };

    logger.debug(
      "postToWorkspaceChannels called with data:",
      postLogAttributes,
    );
    logger.debug(data, postLogAttributes);

    /*
     * A project a master admin blocked posts nothing (BlockedProjectNotifications):
     * each channel the message names is not sent (WorkspaceDeliveryMetrics).
     */
    if (await BlockedProjectNotifications.isBlocked(data.projectId)) {
      logger.debug(
        BlockedProjectNotifications.getNotSentReason("Workspace message"),
        postLogAttributes,
      );

      WorkspaceDeliveryMetrics.recordChannelPostsNotSent({
        workspaceType: data.workspaceType,
        payload: data.workspaceMessagePayload,
      });

      return { workspaceType: data.workspaceType, threads: [] };
    }

    const result: WorkspaceSendMessageResponse =
      await WorkspaceUtil.getWorkspaceTypeUtil(data.workspaceType).sendMessage({
        userId: data.workspaceUserId,
        workspaceMessagePayload: data.workspaceMessagePayload,
        authToken: data.projectOrUserAuthTokenForWorkspace,
        projectId: data.projectId,
      });

    logger.debug(
      "Message posted to workspace channels successfully",
      postLogAttributes,
    );
    logger.debug("Returning thread IDs", postLogAttributes);
    logger.debug(result, postLogAttributes);

    return result;
  }

  @CaptureSpan()
  public static async getChannelMessages(params: {
    channelId: string;
    authToken: string;
    projectId: ObjectID;
    workspaceType: WorkspaceType;
    teamId?: string;
    limit?: number;
    oldestTimestamp?: Date;
  }): Promise<Array<WorkspaceChannelMessage>> {
    switch (params.workspaceType) {
      case WorkspaceType.Slack: {
        const slackParams: {
          channelId: string;
          authToken: string;
          limit?: number;
          oldestTimestamp?: Date;
        } = {
          channelId: params.channelId,
          authToken: params.authToken,
        };

        if (params.limit !== undefined) {
          slackParams.limit = params.limit;
        }

        if (params.oldestTimestamp) {
          slackParams.oldestTimestamp = params.oldestTimestamp;
        }

        return await SlackWorkspace.getChannelMessages(slackParams);
      }
      case WorkspaceType.MicrosoftTeams: {
        if (!params.teamId) {
          logger.error(
            "Team ID is required for Microsoft Teams channel messages",
            { projectId: params.projectId?.toString() },
          );
          return [];
        }

        const teamsParams: {
          channelId: string;
          teamId: string;
          projectId: ObjectID;
          limit?: number;
          oldestTimestamp?: Date;
        } = {
          channelId: params.channelId,
          teamId: params.teamId,
          projectId: params.projectId,
        };

        if (params.limit !== undefined) {
          teamsParams.limit = params.limit;
        }

        if (params.oldestTimestamp) {
          teamsParams.oldestTimestamp = params.oldestTimestamp;
        }

        return await MicrosoftTeamsUtil.getChannelMessages(teamsParams);
      }
      default:
        logger.debug(
          `Unsupported workspace type for channel messages: ${params.workspaceType}`,
          { projectId: params.projectId?.toString() },
        );
        return [];
    }
  }

  /*
   * A channel's messages as an AI draft reads them (the postmortem and the
   * notes). Each message goes in through PromptText: embedded data left
   * out, and held to a draft field's length, so one pasted log cannot push
   * every message after it out of the context.
   */
  @CaptureSpan()
  public static formatMessagesAsContext(
    messages: Array<WorkspaceChannelMessage>,
    options?: {
      includeTimestamp?: boolean;
      includeUsername?: boolean;
      maxLength?: number;
    },
  ): string {
    const includeTimestamp: boolean = options?.includeTimestamp ?? true;
    const includeUsername: boolean = options?.includeUsername ?? true;
    const maxLength: number = options?.maxLength || 50000;

    let context: string = "";

    for (const msg of messages) {
      let line: string = "";

      if (includeTimestamp) {
        const dateStr: string = OneUptimeDate.getDateAsFormattedString(
          msg.timestamp,
        );
        line += `[${dateStr}] `;
      }

      if (includeUsername && msg.username) {
        line += `${msg.username}: `;
      } else if (includeUsername && msg.userId) {
        line += `User ${msg.userId}: `;
      }

      line += PromptText.draftField(msg.text);
      line += "\n";

      // Check if adding this line would exceed max length
      if (context.length + line.length > maxLength) {
        context += "\n... (messages truncated due to length)";
        break;
      }

      context += line;
    }

    return context.trim();
  }
}
