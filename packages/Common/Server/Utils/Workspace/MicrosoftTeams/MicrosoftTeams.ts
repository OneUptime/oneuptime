import { WorkspaceChannelMessage } from "../Workspace";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import { JSONObject } from "../../../../Types/JSON";
import API from "../../../../Utils/API";
import WorkspaceMessagePayload, {
  WorkspaceCheckboxBlock,
  WorkspaceDateTimePickerBlock,
  WorkspaceDropdownBlock,
  WorkspaceMessageBlock,
  WorkspaceMessagePayloadButton,
  WorkspaceModalBlock,
  WorkspacePayloadButtons,
  WorkspacePayloadContext,
  WorkspacePayloadHeader,
  WorkspacePayloadImage,
  WorkspacePayloadInlineImage,
  WorkspacePayloadMarkdown,
  WorkspacePayloadMention,
  WorkspacePayloadMenu,
  WorkspacePayloadMenuOption,
  WorkspaceTextAreaBlock,
  WorkspaceTextBoxBlock,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceMentions from "../WorkspaceMentions";
import logger from "../../Logger";
import Dictionary from "../../../../Types/Dictionary";
import WorkspaceBase, {
  WorkspaceChannel,
  WorkspaceChannelToCreate,
  WorkspaceDirectMessageLocation,
  WorkspaceMessageLocation,
  WorkspaceSendMessageResponse,
  WorkspaceThread,
} from "../WorkspaceBase";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceProjectAuthTokenService from "../../../Services/WorkspaceProjectAuthTokenService";
import SSRFProtection from "../../SSRFProtection";
import WorkspaceProjectAuthToken, {
  MicrosoftTeamsChat,
  MicrosoftTeamsChatType,
  MicrosoftTeamsInstalledTeam,
  MicrosoftTeamsMiscData,
} from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import OneUptimeDate from "../../../../Types/Date";
import {
  MicrosoftTeamsAppClientId,
  MicrosoftTeamsAppClientSecret,
  MicrosoftTeamsAppTenantId,
} from "../../../EnvironmentConfig";

// Import user services
import User from "../../../../Models/DatabaseModels/User";
import UserService from "../../../Services/UserService";

// Import database utilities
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { truncateToLength } from "../../Database/TruncateColumnValue";
import { removeHtmlMarkup } from "../../../../Types/HtmlMarkup";

// Bot Framework SDK imports
import {
  CloudAdapter,
  ConfigurationBotFrameworkAuthentication,
  TeamsActivityHandler,
  TeamsInfo,
  TeamDetails,
  TeamsChannelAccount,
  TeamsPagedMembersResult,
  TurnContext,
  ConversationParameters,
  ConversationReference,
  MessageFactory,
  ConfigurationBotFrameworkAuthenticationOptions,
  Activity,
  ResourceResponse,
} from "./Botbuilder";
import { ExpressRequest, ExpressResponse } from "../../Express";
import BotFrameworkRouting from "./BotFrameworkRouting";
import MicrosoftTeamsServiceUrl from "./MicrosoftTeamsServiceUrl";
import MicrosoftTeamsHosts from "./MicrosoftTeamsHosts";
import MicrosoftTeamsCutChatIds from "./MicrosoftTeamsCutChatIds";
// Teams action handlers and types
import MicrosoftTeamsAuthAction, {
  MicrosoftTeamsAccountNotLinkedException,
  MicrosoftTeamsRequest,
} from "./Actions/Auth";
import MicrosoftTeamsIncidentActions from "./Actions/Incident";
import MicrosoftTeamsRemediationActions from "./Actions/Remediation";
import MicrosoftTeamsPublicNoteApprovalActions from "./Actions/PublicNoteApproval";
import MicrosoftTeamsSecurityPlaybookApprovalActions from "./Actions/SecurityPlaybookApproval";
import WorkspaceSecurityPlaybookApproval from "../WorkspaceSecurityPlaybookApproval";
import {
  MicrosoftTeamsActionType,
  MicrosoftTeamsScheduledMaintenanceActionType,
  MicrosoftTeamsOnCallDutyActionType,
  getMicrosoftTeamsActionType,
} from "./Actions/ActionTypes";
import MicrosoftTeamsActionAnswer from "./MicrosoftTeamsActionAnswer";
import MicrosoftTeamsConnectPrompt from "./MicrosoftTeamsConnectPrompt";
import { WorkspaceAnswer } from "../WorkspaceActionAnswers";
import WorkspaceAiAnswerSources from "../WorkspaceAiAnswerSources";
import {
  WorkspaceConnectRequestAgainKind,
  WorkspaceConnectRequestTeamsPlace,
} from "../WorkspaceConnectRequest";
import ProductBrandingText from "../../ProductBrandingText";
import MicrosoftTeamsAlertActions from "./Actions/Alert";
import MicrosoftTeamsAlertEpisodeActions from "./Actions/AlertEpisode";
import MicrosoftTeamsIncidentEpisodeActions from "./Actions/IncidentEpisode";
import MicrosoftTeamsMonitorActions from "./Actions/Monitor";
import MicrosoftTeamsScheduledMaintenanceActions from "./Actions/ScheduledMaintenance";
import MicrosoftTeamsOnCallDutyActions from "./Actions/OnCallDutyPolicy";
import MicrosoftTeamsActivityDeduplicator from "./MicrosoftTeamsActivityDeduplicator";
import MicrosoftTeamsCreateCommands from "./MicrosoftTeamsCreateCommands";
import MicrosoftTeamsIncidentMoreActions from "./Actions/IncidentMoreActions";
import MicrosoftTeamsPage from "./MicrosoftTeamsPage";
import WorkspaceAiContext from "../WorkspaceAiContext";
import MicrosoftTeamsMentionText from "./MicrosoftTeamsMentionText";
import MicrosoftTeamsHome from "./MicrosoftTeamsHome";
import { getProductOfMicrosoftTeamsAction } from "./Actions/ProductOfAction";
import WorkspaceProductRefusal from "../WorkspaceProductRefusal";
import MicrosoftTeamsCommands, {
  MicrosoftTeamsListCommand,
} from "./MicrosoftTeamsCommands";
import WorkspaceCommands, {
  WorkspaceCommandInput,
  WorkspaceCommandName,
} from "../WorkspaceCommands";
import MicrosoftTeamsMessageSize, {
  MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
} from "./MicrosoftTeamsMessageSize";
import MicrosoftTeamsReplies from "./MicrosoftTeamsReplies";
import MicrosoftTeamsAiAnswer from "./MicrosoftTeamsAiAnswer";
import MicrosoftTeamsInlineImages from "./MicrosoftTeamsInlineImages";
import WorkspaceDeliveryMetrics, {
  WorkspaceChannelPost,
  WorkspaceChannelPosts,
} from "../WorkspaceDeliveryMetrics";
import { NotificationProviderConfig } from "../../Telemetry/NotificationDeliveryMetrics";
import MicrosoftTeamsCardProject from "./MicrosoftTeamsCardProject";
import MicrosoftTeamsAffectedResources from "./MicrosoftTeamsAffectedResources";
import MicrosoftTeamsProjectChoice, {
  MicrosoftTeamsProjectChoiceKind,
  MicrosoftTeamsProjectChoiceRequest,
} from "./MicrosoftTeamsProjectChoice";
import { WorkspaceProjectChoiceTaken } from "../WorkspaceProjectChoiceStore";
import WorkspaceInlineImages from "../WorkspaceInlineImages";
import WorkspaceChannelNotFound from "../WorkspaceChannelNotFound";
import WorkspacePostRefusalUtil, {
  WorkspacePostRefusal,
  WorkspacePostRefusalScope,
} from "../WorkspacePostRefusal";
import MicrosoftTeamsRefusal from "./MicrosoftTeamsRefusal";
import ChatInlineImages from "../../../../Utils/Markdown/ChatInlineImages";
import { replacePipeTables } from "../../../../Utils/Markdown/PipeTables";
import { cutToLength } from "../../../../Utils/Markdown/OverLongText";
import {
  FULL_WIDTH_COLON,
  MessageCardFact,
  MessageCardLink,
  MessageCardPart,
  MessageCardSection,
  findFact,
  findMessageCardLinks,
  isOnlyLinks,
  toLabelKey,
  toMessageCardSections,
  withLinksAsText,
} from "./MicrosoftTeamsMessageCardText";
import { getEveryWordingOf } from "../../ServerTranslation";

/*
 * AI Ops - observability assistant imports. These power the natural-language
 * "ask" experience where a Teams user can question the OneUptime AI about
 * their logs, traces, metrics, incidents and monitors.
 */
import type { ObservabilityAssistantResult } from "../../AI/Chat/ObservabilityAssistant";
import WorkspaceActionAuthorization from "../WorkspaceActionAuthorization";
import WorkspaceProjectResolver, {
  WorkspaceAmbiguousRetry,
  WorkspaceAmbiguousRetryKind,
  WorkspaceProjectClues,
  WorkspaceProjectResolution,
} from "../WorkspaceProjectResolution";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import WorkspaceAiRefusal from "../WorkspaceAiRefusal";
import AIService, {
  AI_DISABLED_MESSAGE,
  getProjectDailyLimitMessage,
  ProjectAiDailyLimitStatus,
} from "../../../Services/AIService";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import FeedMarkdown, {
  mdText,
  MarkdownText,
} from "../../../../Utils/Markdown/FeedMarkdown";

// A CommonMark backslash escape: a backslash before ASCII punctuation.
const MARKDOWN_BACKSLASH_ESCAPE_PATTERN: RegExp = /\\([!-/:-@[-`{-~])/g;

/*
 * The id of a card menu's dropdown (WorkspacePayloadMenu), which a press of
 * its button submits: Teams adds what the card's inputs hold to the
 * button's data, so the option chosen arrives as the press's actionValue -
 * where a button of one option carries it in its data.
 */
export const MICROSOFT_TEAMS_MENU_INPUT_ID: string = "actionValue";

// The most options a card's menu lists: as many as Slack's select takes.
const MAX_CARD_MENU_OPTIONS: number = 100;

// The most characters of an option a card's menu, or its button, shows.
const CARD_MENU_OPTION_MAX_LENGTH: number = 75;

// A run of whitespace: an option's text is one line.
const CARD_MENU_WHITESPACE: RegExp = /\s+/g;

/*
 * A line (already trimmed) that opens or closes a fence: three or more
 * backticks or tildes - as leniently as FeedMarkdown.aiWritten finds
 * one, so code that keeps its characters there is shown as code here.
 */
const MESSAGE_CARD_FENCE_PATTERN: RegExp = /^(`{3,}|~{3,})/;

/*
 * The labels of a message's long text - its description and its note - as
 * toLabelKey compares them: in English and in every language a status
 * page's subscribers are written to in (Common/Server/Locales). A card
 * shows such a line as text, never as a fact: a description that is a
 * fact shows its first line among the facts and the rest of it apart,
 * above them.
 */
const TEXT_LABEL_KEYS: ReadonlySet<string> = new Set<string>(
  ["Description:", "Note:"]
    .flatMap((label: string): Array<string> => {
      return getEveryWordingOf(label);
    })
    .map(toLabelKey),
);

type GetMessageCardFenceOpeningFunction = (line: string) => string | null;

/*
 * The fence a line (already trimmed) opens - its run of backticks or tildes
 * - or null. A backtick fence's info string has no backtick in it: "```x```
 * y" is inline code, not a fence.
 */
const getMessageCardFenceOpening: GetMessageCardFenceOpeningFunction = (
  line: string,
): string | null => {
  const fence: RegExpExecArray | null = MESSAGE_CARD_FENCE_PATTERN.exec(line);

  if (!fence) {
    return null;
  }

  const run: string = fence[1]!;

  if (run.startsWith("`") && line.slice(fence[0].length).includes("`")) {
    return null;
  }

  return run;
};

type EscapeMessageCardCodeFunction = (text: string) => string;

type EscapeMessageCardCellFunction = (cell: string) => string;

// A table row's cells: split at each "|" that is not escaped.
const MESSAGE_CARD_CELL_SEPARATOR_PATTERN: RegExp = /(?<!\\)\|/;

/*
 * A line of fenced code as a MessageCard section shows it: the characters
 * HTML would read escaped, so "<img ...>" or a comment in it is text.
 */
const escapeMessageCardCode: EscapeMessageCardCodeFunction = (
  text: string,
): string => {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
};

/*
 * A table cell in a MessageCard's HTML table. Teams reads no Markdown
 * inside the table, so the cell's Markdown escapes are undone - the text
 * reads as written - and what HTML would read is escaped: a "<img ...>" in a
 * name stays those characters.
 */
const escapeMessageCardCell: EscapeMessageCardCellFunction = (
  cell: string,
): string => {
  return escapeMessageCardCode(
    cell.replace(MARKDOWN_BACKSLASH_ESCAPE_PATTERN, "$1"),
  );
};

// Microsoft Teams apps should always be single-tenant
const MICROSOFT_TEAMS_APP_TYPE: string = "SingleTenant";

/*
 * Outcome of mapping a Microsoft tenant id to a OneUptime project.
 *
 * projectAuth is null both when nothing matched and when the tenant is
 * connected to several projects — isAmbiguous distinguishes the two so callers
 * can give the right remedy.
 */
export interface MicrosoftTeamsTenantResolution {
  projectAuth: WorkspaceProjectAuthToken | null;
  isAmbiguous: boolean;
  candidateProjectIds: Array<ObjectID>;
  /*
   * For a tenant connected to several projects, what the activity's own
   * clues told (WorkspaceProjectResolution): which project, or, still
   * ambiguous, which projects the person is in.
   */
  resolution?: WorkspaceProjectResolution | undefined;
}

/*
 * Whether the OneUptime Teams app is installed in a given team.
 *
 * Unknown is a first-class outcome, not an error: checking installation needs a
 * Graph permission that deployments connected before it was documented have not
 * consented to, and a tenant that answers "I won't tell you" must never be
 * reported to an admin as "the app is not installed".
 *
 * PermissionDenied is that same "I won't tell you", separated out because it is
 * the one flavour of Unknown the admin can fix in a minute — Microsoft is not
 * failing, it is refusing, and it names the grant that would stop it. Folding it
 * in with transport errors is what left admins reading a list of four possible
 * causes when OneUptime could have told them which one it was.
 */
export enum MicrosoftTeamsAppInstallState {
  Installed = "Installed",
  NotInstalled = "NotInstalled",
  PermissionDenied = "PermissionDenied",
  Unknown = "Unknown",
}

/*
 * The Graph application permission that lets OneUptime read a team's installed
 * apps, and so tell "the app is missing" apart from "the app is there but is a
 * different package".
 *
 * Server-side error text builds off this constant. The setup documentation and
 * the docs site still spell it out literally, because prose there explains the
 * permission rather than just naming it — if you rename it here, grep for the
 * literal too.
 */
export const MICROSOFT_TEAMS_INSTALL_READ_PERMISSION: string =
  "TeamsAppInstallation.ReadForTeam.All";

/*
 * The resource-specific (per chat) permission that lets OneUptime read a group
 * chat's name (its Graph "topic") with the app-only token. Bot Framework
 * activities from group chats do not reliably carry the name, so without this
 * a group chat can only be named after its members. It is granted per chat
 * when the app is installed or updated there with a manifest that requests it.
 * (The tenant-wide Chat.ReadBasic.WhereInstalled application permission works
 * with the same call, for admins who would rather grant it once.)
 */
export const MICROSOFT_TEAMS_CHAT_TOPIC_READ_PERMISSION: string =
  "ChatSettings.Read.Chat";

export enum MicrosoftTeamsChatTopicLookupStatus {
  Found = "Found", // the chat has a name in Teams.
  NoTopic = "NoTopic", // the chat exists but nobody has named it.
  PermissionDenied = "PermissionDenied",
  Unknown = "Unknown",
}

export interface MicrosoftTeamsChatTopicLookup {
  status: MicrosoftTeamsChatTopicLookupStatus;
  topic?: string | undefined; // set only when status is Found.
}

export interface MicrosoftTeamsChatNameRefreshResult {
  // The project's chats as stored once the refresh has been written.
  chats: Record<string, MicrosoftTeamsChat>;
  // Group chats whose name Microsoft refused to share (permission missing).
  permissionDeniedChatIds: Array<string>;
  // Group chats whose name could not be read for any other reason.
  failedChatIds: Array<string>;
}

// A chat's name and the Teams name it was built from, as Refresh Chats writes them.
export interface MicrosoftTeamsChatNameUpdate {
  name: string;
  topic?: string | undefined; // absent: the chat has no name in Teams.
}

// How many Graph chat lookups Refresh Chats runs at once.
const MICROSOFT_TEAMS_CHAT_TOPIC_LOOKUP_CONCURRENCY: number = 5;

/*
 * Per-lookup ceiling. Concurrent refreshes of a project share one run, so a
 * lookup that never answers would otherwise hold every later Refresh Chats
 * for that project.
 */
const MICROSOFT_TEAMS_CHAT_TOPIC_LOOKUP_TIMEOUT_IN_MS: number = 15000;

/*
 * Chat names are kept short enough to read at a glance where OneUptime
 * shows them (a rule's chat picker, Notification Logs) — Teams chat names
 * can be much longer. A chat's id is never shortened: it is how the chat is
 * reached again (WorkspaceStoredValue).
 */
const MICROSOFT_TEAMS_CHAT_NAME_MAX_LENGTH: number = 80;

// How many member names a group chat named after its members shows.
const MICROSOFT_TEAMS_CHAT_NAME_MEMBERS_SHOWN: number = 3;

/*
 * Microsoft's wording when the Bot Framework refuses a proactive post because
 * the app is not a member of the target conversation. Matched case-insensitively
 * so we can replace it with something the admin can act on.
 */
const MICROSOFT_TEAMS_ROSTER_ERROR_FRAGMENTS: Array<string> = [
  "not part of the conversation roster",
  "bot is not part of the conversation",
];

// Maximum number of pages to fetch when paginating teams
const MICROSOFT_TEAMS_MAX_PAGES: number = 500;

// The most people of a team's roster read (MicrosoftTeamsUtil.getTeamRoster).
export const MICROSOFT_TEAMS_MAX_ROSTER_MEMBERS: number = 10000;

// One person of a team, as its roster tells them.
export interface MicrosoftTeamsRosterMember {
  // Their Microsoft Entra object id: what a tag's member is.
  aadObjectId: string;
  email: string;
  userPrincipalName: string;
  name: string;
}

/*
 * Hosts that may receive a Teams incoming webhook. Legacy Connector webhooks
 * use Office domains. Teams Workflows use regional logic.azure.com hosts, and
 * current Power Automate trigger URLs use environment.api.powerplatform.com.
 * Keep the Power Platform suffix narrow because this allowlist is also an SSRF
 * boundary for user-supplied workflow and subscriber URLs.
 */
export const MICROSOFT_TEAMS_WEBHOOK_DOMAINS: Array<string> = [
  "office.com",
  "office365.com",
  "logic.azure.com",
  "environment.api.powerplatform.com",
];

export default class MicrosoftTeamsUtil extends WorkspaceBase {
  private static cachedAdapter: CloudAdapter | null = null;
  private static readonly WELCOME_CARD_STATE_KEY: string =
    "oneuptime.microsoftTeams.welcomeCardSent";
  // Get or create Bot Framework adapter for a specific tenant
  private static getBotAdapter(): CloudAdapter {
    if (this.cachedAdapter) {
      return this.cachedAdapter;
    }

    // Before any credential is read: a cloud nobody can name sends nothing.
    MicrosoftTeamsHosts.getCloud();

    if (!MicrosoftTeamsAppClientId || !MicrosoftTeamsAppClientSecret) {
      throw new BadDataException(
        "Microsoft Teams App credentials not configured",
      );
    }

    if (!MicrosoftTeamsAppTenantId) {
      throw new BadDataException(
        "Microsoft Teams app tenant ID is not configured",
      );
    }

    logger.debug(
      "Creating Bot Framework adapter with authentication configuration",
    );
    logger.debug(`App ID: ${MicrosoftTeamsAppClientId}`);
    logger.debug(`App Type: ${MICROSOFT_TEAMS_APP_TYPE}`);
    logger.debug(`Tenant ID: ${MicrosoftTeamsAppTenantId}`);

    /*
     * Each of the SDK's requests - the token check of every incoming
     * activity, the bot's own tokens, its replies - on the outbound proxy's
     * route, as every other request of the server (issue #10763).
     */
    const botFrameworkAuthentication: ConfigurationBotFrameworkAuthentication =
      BotFrameworkRouting.createAuthentication(
        this.getBotAuthenticationOptions(),
      );
    const adapter: CloudAdapter = new CloudAdapter(botFrameworkAuthentication);
    this.cachedAdapter = adapter;

    logger.debug("Bot Framework adapter created successfully");
    return adapter;
  }
  /*
   * How the Bot Framework SDK authenticates the bot, both ways: as a
   * single-tenant app of MICROSOFT_TEAMS_APP_TENANT_ID, and - for a bot
   * registered in Azure Government (GCC High and DoD) - on the Bot
   * Framework's US Government channel, which the SDK reads as its
   * government settings: tokens for sending from login.microsoftonline.us
   * for api.botframework.us, and incoming requests checked against the
   * keys at login.botframework.azure.us. In Azure's public cloud
   * (Commercial and GCC) no channel is named, and the SDK uses its public
   * settings, as before.
   */
  public static getBotAuthenticationOptions(): ConfigurationBotFrameworkAuthenticationOptions {
    const channelService: string | undefined =
      MicrosoftTeamsHosts.getBotChannelService();

    return {
      MicrosoftAppId: MicrosoftTeamsAppClientId || undefined,
      MicrosoftAppPassword: MicrosoftTeamsAppClientSecret || undefined,
      MicrosoftAppType: MICROSOFT_TEAMS_APP_TYPE,
      MicrosoftAppTenantId: MicrosoftTeamsAppTenantId || undefined,
      ...(channelService ? { ChannelService: channelService } : {}),
    };
  }

  // Helper method to get a valid access token, refreshing if necessary
  public static async getValidAccessToken(data: {
    authToken: string;
    projectId: ObjectID;
  }): Promise<string> {
    logger.debug("=== getValidAccessToken called ===", {
      projectId: data.projectId?.toString(),
    });

    if (!data.projectId) {
      throw new BadDataException(
        "projectId is required to get Microsoft Teams access token",
      );
    }
    logger.debug(`Project ID: ${data.projectId.toString()}`);
    logger.debug(
      `Auth token (first 20 chars): ${data.authToken?.substring(0, 20)}...`,
    );

    // Get project auth and check token expiration
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    logger.debug(`Project auth found: ${Boolean(projectAuth)}`);
    if (projectAuth) {
      logger.debug(
        `Project auth has miscData: ${Boolean(projectAuth.miscData)}`,
      );
    }

    if (!projectAuth || !projectAuth.miscData) {
      logger.error(
        "Microsoft Teams integration not found for this project - no project auth or miscData",
        {
          projectId: data.projectId.toString(),
        },
      );
      throw new BadDataException(
        "Microsoft Teams integration not found for this project",
      );
    }

    const tenantId: string | undefined = projectAuth.workspaceProjectId;

    logger.debug(`Resolved tenant ID: ${tenantId}`);

    if (!tenantId) {
      logger.error(
        "Microsoft Teams tenant ID missing from project auth configuration",
        {
          projectId: data.projectId.toString(),
        },
      );
      throw new BadDataException(
        "Microsoft Teams tenant ID not found for this project",
      );
    }

    /*
     * The Graph app token is the row's authToken and its expiry is
     * authTokenExpiresAt, both server-only columns. It used to be cached in
     * miscData as well, which every project Viewer can read.
     */
    const cachedToken: string | undefined = projectAuth.authToken;
    const cachedTokenExpiresAt: Date | undefined =
      projectAuth.authTokenExpiresAt || undefined;
    const hasCachedToken: boolean = Boolean(
      cachedToken && cachedToken.includes("."),
    );

    logger.debug(`Cached app access token exists: ${hasCachedToken}`);
    logger.debug(
      `Cached app access token expires at: ${
        cachedTokenExpiresAt
          ? OneUptimeDate.toString(cachedTokenExpiresAt)
          : "unknown"
      }`,
    );

    let isCachedTokenExpired: boolean = false;

    if (hasCachedToken && cachedTokenExpiresAt) {
      const now: Date = OneUptimeDate.getCurrentDate();
      isCachedTokenExpired = OneUptimeDate.isAfter(now, cachedTokenExpiresAt);
      const secondsToExpiry: number =
        OneUptimeDate.getSecondsTo(cachedTokenExpiresAt);
      logger.debug(`Token expires in ${secondsToExpiry} seconds`);
      logger.debug(`Token is expired: ${isCachedTokenExpired}`);

      // Refresh when already expired or expiring within the next 5 minutes.
      if (!isCachedTokenExpired && secondsToExpiry > 300) {
        logger.debug(
          "Using cached app access token for Microsoft Graph API call",
        );
        return cachedToken!;
      }

      logger.debug(
        "Access token is expired or expiring soon, attempting to refresh",
      );
    } else if (hasCachedToken) {
      /*
       * No recorded expiry: the connection predates authTokenExpiresAt. The
       * token may be long dead, so mint a fresh one (which records its
       * expiry) instead of handing it out unchecked.
       */
      logger.debug(
        "App access token has no recorded expiry, attempting to refresh",
      );
    } else {
      logger.debug("No valid app access token found, attempting to refresh");
    }

    const newToken: string | null = await this.refreshAccessToken({
      projectId: data.projectId,
      tenantId,
    });

    if (newToken) {
      logger.debug("Successfully refreshed token");
      return newToken;
    }

    // A token we know has expired is useless; one that may still work is not.
    if (hasCachedToken && !isCachedTokenExpired) {
      logger.warn("Failed to refresh token, falling back to cached token");
      return cachedToken!;
    }

    logger.error("Could not obtain valid access token for Microsoft Teams", {
      projectId: data.projectId.toString(),
    });
    throw new BadDataException(
      "Could not obtain valid access token for Microsoft Teams",
    );
  }

  // Method to refresh the Microsoft Teams access token
  private static async refreshAccessToken(data: {
    projectId: ObjectID;
    tenantId: string;
  }): Promise<string | null> {
    logger.debug("=== refreshAccessToken called ===", {
      projectId: data.projectId?.toString(),
    });

    if (!data.projectId) {
      throw new BadDataException(
        "projectId is required to refresh Microsoft Teams access token",
      );
    }

    logger.debug(`Project ID: ${data.projectId.toString()}`);
    logger.debug(`Tenant ID: ${data.tenantId}`);

    try {
      // Check if we have the necessary client credentials
      if (!MicrosoftTeamsAppClientId || !MicrosoftTeamsAppClientSecret) {
        logger.error(
          "Microsoft Teams app client credentials are not configured",
        );
        logger.error(
          "Please set MICROSOFT_TEAMS_APP_CLIENT_ID and MICROSOFT_TEAMS_APP_CLIENT_SECRET environment variables",
        );
        return null;
      }

      logger.debug("Client credentials are configured");

      if (!data.tenantId) {
        logger.error("Tenant ID not provided, cannot refresh token");
        return null;
      }

      logger.debug(
        `Attempting to refresh Microsoft Teams access token for project ${data.projectId.toString()}`,
      );
      logger.debug(`Using tenant ID: ${data.tenantId}`);

      /*
       * Use OAuth 2.0 client credentials flow to get a new app access token,
       * from the sign-in of the Microsoft cloud this server's Teams is in.
       */
      const tokenUrl: string = `${MicrosoftTeamsHosts.getSignInOrigin()}/${encodeURIComponent(
        data.tenantId,
      )}/oauth2/v2.0/token`;
      logger.debug(`Token URL: ${tokenUrl}`);

      const tokenRequestBody: JSONObject = {
        client_id: MicrosoftTeamsAppClientId,
        client_secret: MicrosoftTeamsAppClientSecret,
        grant_type: "client_credentials",
        scope: MicrosoftTeamsHosts.getGraphDefaultScope(),
      };

      logger.debug("Making token refresh request to Microsoft");
      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post({
          url: URL.fromString(tokenUrl),
          data: tokenRequestBody,
          headers: {
            "Content-Type": "application/x-www-form-urlencoded",
            Accept: "application/json",
          },
        });

      if (response instanceof HTTPErrorResponse) {
        logger.error("Error refreshing Microsoft Teams access token:");
        logger.error(response);
        return null;
      }

      logger.debug("Token refresh response received successfully");
      const tokenData: JSONObject = response.data;
      const newAccessToken: string = tokenData["access_token"] as string;
      const expiresIn: number = tokenData["expires_in"] as number; // seconds

      logger.debug(`New access token received: ${Boolean(newAccessToken)}`);
      logger.debug(`Token expires in: ${expiresIn} seconds`);

      if (!newAccessToken) {
        logger.error("No access token received in token refresh response");
        return null;
      }

      // Calculate expiry time
      const now: Date = OneUptimeDate.getCurrentDate();
      const expiryDate: Date = OneUptimeDate.addRemoveSeconds(
        now,
        expiresIn - 300,
      ); // Subtrutes buffer

      logger.debug(
        `Token expiry calculated: ${OneUptimeDate.toString(expiryDate)}`,
      );

      /*
       * Only the token columns are written. miscData is readable by every
       * project Viewer, so the token must never go there, and rewriting
       * miscData from a copy taken before the OAuth round-trip would erase
       * chats captured into availableChats by bot install events meanwhile.
       */
      logger.debug("Saving updated token to database");
      await WorkspaceProjectAuthTokenService.saveRefreshedAuthToken({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
        workspaceProjectId: data.tenantId,
        authToken: newAccessToken,
        authTokenExpiresAt: expiryDate,
      });

      logger.debug("Microsoft Teams access token refreshed successfully");
      logger.debug(
        `New token expires at: ${OneUptimeDate.toString(expiryDate)}`,
      );

      return newAccessToken;
    } catch (error) {
      logger.error("Error refreshing Microsoft Teams access token:", {
        projectId: data.projectId.toString(),
      });
      logger.error(error);
      return null;
    }
  }

  // Extract action type and value from Teams Adaptive Card submit value
  private static extractActionFromValue(value: JSONObject): {
    actionType: MicrosoftTeamsActionType;
    actionValue: string;
  } {
    /*
     * Support multiple shapes that Teams may send for Adaptive Card submits
     * 1) { action: "ack-incident", actionValue: "<id>" }
     * 2) { data: { action: "ack-incident", actionValue: "<id>" } }
     * 3) { action: { type: "Action.Submit", data: { action: "ack-incident", actionValue: "<id>" } } }
     */
    let actionType: string = (value["action"] as string) || "";
    let actionValue: string = (value["actionValue"] as string) || "";

    const valData: JSONObject | undefined =
      (value["data"] as JSONObject) || undefined;
    if ((!actionType || !actionValue) && valData) {
      actionType = (valData["action"] as string) || actionType;
      actionValue = (valData["actionValue"] as string) || actionValue;
    }

    const actionObj: JSONObject | undefined = value[
      "action"
    ] as unknown as JSONObject;
    if (
      (!actionType || !actionValue) &&
      actionObj &&
      typeof actionObj === "object"
    ) {
      const embeddedData: JSONObject | undefined =
        (actionObj["data"] as JSONObject) || undefined;
      if (embeddedData) {
        actionType = (embeddedData["action"] as string) || actionType;
        actionValue = (embeddedData["actionValue"] as string) || actionValue;
      }
    }

    // A card's button carries Slack's id for some actions: read as Teams'.
    return {
      actionType: getMicrosoftTeamsActionType(actionType),
      actionValue,
    };
  }

  /**
   * Converts markdown tables to HTML tables for Teams MessageCard.
   * Teams MessageCard supports HTML in the text field.
   */
  private static convertMarkdownTablesToHtml(markdown: string): string {
    // Tables are found in one pass over the lines (Utils/Markdown/PipeTables).
    return replacePipeTables(markdown, (lines: Array<string>): string => {
      // Parse header row
      const headerLine: string = lines[0] || "";
      const headers: Array<string> = headerLine
        .split(MESSAGE_CARD_CELL_SEPARATOR_PATTERN)
        .map((cell: string) => {
          return cell.trim();
        })
        .filter((cell: string) => {
          return cell.length > 0;
        });

      // Skip separator line (line with dashes) and get data rows
      const dataRows: Array<string> = lines.slice(2);

      // Build HTML table
      let html: string =
        '<table style="border-collapse: collapse; width: 100%;">';

      // Header row
      html += "<tr>";
      for (const header of headers) {
        html += `<th style="border: 1px solid #ddd; padding: 8px; background-color: #f2f2f2; text-align: left;"><strong>${escapeMessageCardCell(header)}</strong></th>`;
      }
      html += "</tr>";

      // Data rows
      for (const row of dataRows) {
        const cells: Array<string> = row
          .split(MESSAGE_CARD_CELL_SEPARATOR_PATTERN)
          .map((cell: string) => {
            return cell.trim();
          })
          .filter((cell: string) => {
            return cell.length > 0;
          });

        if (cells.length === 0) {
          continue;
        }

        html += "<tr>";
        for (const cell of cells) {
          html += `<td style="border: 1px solid #ddd; padding: 8px;">${escapeMessageCardCell(cell)}</td>`;
        }
        html += "</tr>";
      }

      html += "</table>";

      return html;
    });
  }

  private static buildMessageCardFromMarkdown(markdown: string): JSONObject {
    /*
     * An incoming webhook's card cannot carry a screenshot's base64 (and a
     * Teams webhook refuses a message that large): an image whose address
     * is a data: URL is its alt text. The card is measured as it is sent,
     * whatever the size of its text - a table that fits as Markdown can be
     * HTML several times as big - and when it is more than an incoming
     * webhook takes (MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES) its
     * text is cut, in proportion and with a note, until the card fits
     * (fitMarkdownText). A card that fits is the card it always was.
     */
    let lastCard: { markdown: string; card: JSONObject } | null = null;

    // The card for a text, built once however often it is measured.
    const buildCard: (fitted: string) => JSONObject = (
      fitted: string,
    ): JSONObject => {
      if (!lastCard || lastCard.markdown !== fitted) {
        lastCard = {
          markdown: fitted,
          card: this.buildMessageCardFromFittedMarkdown(fitted),
        };
      }

      return lastCard.card;
    };

    const fittedMarkdown: string = MicrosoftTeamsMessageSize.fitMarkdownText(
      ChatInlineImages.toText(markdown),
      (fitted: string): number => {
        return MicrosoftTeamsMessageSize.getIncomingWebhookSizeInBytes(
          buildCard(fitted),
        );
      },
      MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    );

    return buildCard(fittedMarkdown);
  }

  private static buildMessageCardFromFittedMarkdown(
    markdownWithoutInlineImages: string,
  ): JSONObject {
    /*
     * Teams MessageCard has limited markdown support. Headings like '##' are not supported
     * and single newlines can collapse. Convert common patterns to a structured card.
     */

    // First, convert markdown tables to HTML
    const markdownWithHtmlTables: string = this.convertMarkdownTablesToHtml(
      markdownWithoutInlineImages,
    );

    const lines: Array<string> = markdownWithHtmlTables
      .split("\n")
      .map((l: string) => {
        return l.trim();
      })
      .filter((l: string) => {
        return l.length > 0;
      });

    let title: string = "";
    const actions: Array<JSONObject> = [];
    // The card's text and facts, in the order the message wrote them.
    const cardParts: Array<MessageCardPart> = [];

    /*
     * Extract title from the first non-empty line and strip markdown heading
     * markers - unless that line opens a fence: then the card has no title
     * line, and the fence is read below like any other.
     */
    if (
      lines.length > 0 &&
      getMessageCardFenceOpening(lines[0] ?? "") === null
    ) {
      const firstLine: string = lines[0] ?? "";
      title = firstLine
        .replace(/^#+\s*/, "") // remove leading markdown headers like ##
        .replace(/^\*\*|\*\*$/g, "") // remove stray bold markers if any
        .trim();
      // Remove markdown link syntax from title for cleaner rendering
      title = withLinksAsText(title, findMessageCardLinks(title));
      // Sanitize unmatched bold markers if any remain
      const boldCountTitle: number = (title.match(/\*\*/g) || []).length;
      if (boldCountTitle % 2 !== 0) {
        title = title.replace(/\*\*/g, "");
      }
      lines.shift();
    }

    // Helper to clean up unmatched bold markers that can break rendering
    const sanitizeMarkdownText: (text: string) => string = (
      text: string,
    ): string => {
      const boldCount: number = (text.match(/\*\*/g) || []).length;
      // If we have an odd number of **, remove them all to avoid raw markers showing
      if (boldCount % 2 !== 0) {
        text = text.replace(/\*\*/g, "");
      }
      // Collapse multiple spaces introduced by replacements
      return text.replace(/\s{2,}/g, " ");
    };

    /*
     * Fenced code - a command, a snippet, a log line - is shown as it is. A
     * MessageCard has no code blocks, so a "[text](url)" in one would become
     * a button and an "<img>" or a comment in one HTML: its lines are
     * escaped for HTML and kept out of the buttons and the facts.
     */
    let openFenceRun: string | null = null;

    for (const line of lines) {
      const fence: RegExpExecArray | null =
        MESSAGE_CARD_FENCE_PATTERN.exec(line);
      const afterFence: string = fence ? line.slice(fence[0].length) : "";

      if (openFenceRun !== null) {
        if (
          fence &&
          fence[1]![0] === openFenceRun[0] &&
          fence[1]!.length >= openFenceRun.length &&
          afterFence.trim() === ""
        ) {
          openFenceRun = null;
        }

        cardParts.push({ text: escapeMessageCardCode(line) });
        continue;
      }

      const opening: string | null = getMessageCardFenceOpening(line);

      if (opening !== null) {
        openFenceRun = opening;
        cardParts.push({ text: escapeMessageCardCode(line) });
        continue;
      }

      // Extract links to actions and keep link display text in-place (without markdown)
      const links: Array<MessageCardLink> = findMessageCardLinks(line);

      for (const link of links) {
        // The button's name is plain text: an escape in the link's text is undone.
        const name: string = link.text.replace(
          MARKDOWN_BACKSLASH_ESCAPE_PATTERN,
          "$1",
        );
        actions.push({
          ["@type"]: "OpenUri",
          name: name,
          targets: [
            {
              os: "default",
              uri: link.url,
            },
          ],
        });
      }

      /*
       * A line of nothing but links - "[View Status Page](...) |
       * [Unsubscribe](...)" - is the card's buttons: its words as text
       * too would sit right above them, saying them twice.
       */
      if (isOnlyLinks(line, links)) {
        continue;
      }

      /*
       * Replace the markdown link with just its text to preserve sentence
       * flow. The section is read as Markdown, so the text stays as it was
       * written, escapes and all: unescaped, a title's "[x](...)" would turn
       * into a link there.
       */
      const lineWithoutLinks: string = withLinksAsText(line, links).trim();

      // Parse facts of the form **Label:** value
      const factMatch: MessageCardFact | null = findFact(lineWithoutLinks);

      if (factMatch) {
        const name: string = factMatch.name.trim();
        const value: string = factMatch.value.trim();

        /*
         * A description or a note, in any language, is text under its
         * label; so is a label with nothing after it ("**Notiz:**" over the
         * note's own lines), which as a fact is an empty row, its text apart
         * from it above the facts.
         */
        if (TEXT_LABEL_KEYS.has(toLabelKey(name)) || !value) {
          // The colon the label was written with: Chinese writes "：".
          const colon: string = factMatch.isFullWidthColon
            ? FULL_WIDTH_COLON
            : ":";

          // Both parts come out of the Markdown line: they stay Markdown.
          cardParts.push({
            text: mdText`**${FeedMarkdown.asMarkdown(name)}${FeedMarkdown.asMarkdown(colon)}** ${FeedMarkdown.asMarkdown(value)}`.toString(),
          });
        } else {
          cardParts.push({ fact: { name: name, value: value } });
        }
      } else if (lineWithoutLinks) {
        cardParts.push({ text: sanitizeMarkdownText(lineWithoutLinks) });
      }
    }

    const payload: JSONObject = {
      ["@type"]: "MessageCard",
      ["@context"]: "https://schema.org/extensions",
      title: title,
      /*
       * The summary is plain text (Teams shows it in notifications and the
       * activity feed), so the Markdown escapes the title was written with
       * are undone there: it reads as the title was typed.
       */
      summary: title.replace(MARKDOWN_BACKSLASH_ESCAPE_PATTERN, "$1"),
    };

    /*
     * Its text and facts in the order the message wrote them, each section
     * read as Markdown (toMessageCardSections): Teams draws a section's text
     * above its facts, so one section put a description written under the
     * severity above it.
     */
    const sections: Array<MessageCardSection> =
      toMessageCardSections(cardParts);

    if (sections.length > 0) {
      payload["sections"] = sections as unknown as Array<JSONObject>;
    }

    if (actions.length > 0) {
      payload["potentialAction"] = actions;
    }

    return payload;
  }

  /*
   * Posts to an incoming webhook - a status page subscriber's - recorded
   * for the platform's operator (WorkspaceDeliveryMetrics): a success when
   * Teams took it, a failure when it did not, or the address is not a Teams
   * webhook's.
   */
  @CaptureSpan()
  public static override async sendMessageToChannelViaIncomingWebhook(data: {
    url: URL;
    text: string;
    // Whose webhook it is: a project's, unless said otherwise.
    providerConfig?: NotificationProviderConfig | undefined;
    // False for a post that is no notification (a workflow's step): not counted.
    isNotification?: boolean | undefined;
  }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> {
    return await WorkspaceDeliveryMetrics.measureIncomingWebhookPost(
      {
        workspaceType: WorkspaceType.MicrosoftTeams,
        providerConfig: data.providerConfig,
        isNotification: data.isNotification,
      },
      (): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
        return this.postToIncomingWebhook({ url: data.url, text: data.text });
      },
    );
  }

  private static async postToIncomingWebhook(data: {
    url: URL;
    text: string;
  }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> {
    /*
     * Never the webhook's address: it is the channel's credential, kept
     * encrypted at rest (#9013).
     */
    logger.debug(
      `Sending a message of ${data.text.length} characters to a Teams channel via its incoming webhook.`,
    );

    /*
     * Enforced at the sink, not only at the callers: this URL reaches here from
     * workflow arguments and from status page subscribers, and a caller that
     * forgets the pin is an SSRF from the API server.
     */
    if (!MicrosoftTeamsUtil.isValidMicrosoftTeamsIncomingWebhookUrl(data.url)) {
      throw new BadDataException(
        `Microsoft Teams Webhook URL must be an https URL on ${MICROSOFT_TEAMS_WEBHOOK_DOMAINS.join(" or ")}.`,
      );
    }

    // Build a structured MessageCard from markdown for better rendering in Teams
    const payload: JSONObject = this.buildMessageCardFromMarkdown(data.text);

    const apiResult: HTTPResponse<JSONObject> | HTTPErrorResponse | null =
      await API.post({
        url: data.url,
        data: payload,
        options: {
          /*
           * The host is pinned to Microsoft, but do not let a redirect from it
           * bounce this request to an internal address.
           */
          doNotFollowRedirects: true,
        },
      });

    if (!apiResult) {
      logger.error(
        "Could not send message to Teams channel via incoming webhook.",
      );
      throw new Error(
        "Could not send message to Teams channel via incoming webhook.",
      );
    }

    if (apiResult instanceof HTTPErrorResponse) {
      logger.error(
        "Error sending message to Teams channel via incoming webhook:",
      );
      logger.error(apiResult);
      throw apiResult;
    }

    logger.debug(
      "Message sent to Teams channel via incoming webhook successfully:",
    );
    logger.debug(apiResult);

    return apiResult;
  }

  public static isValidMicrosoftTeamsIncomingWebhookUrl(
    incomingWebhookUrl: URL,
  ): boolean {
    /*
     * Pin on the URL's HOST, not on a substring of the whole URL. Subscribers
     * (including unauthenticated ones on a public status page) supply this
     * value and the server POSTs to it, so a substring check was satisfied by
     * an attacker-controlled path or query — `http://169.254.169.254/?x=office.com`
     * passed and turned this into an SSRF into the cloud metadata endpoint.
     */
    return SSRFProtection.isUrlOnAllowedDomain(
      incomingWebhookUrl,
      MICROSOFT_TEAMS_WEBHOOK_DOMAINS,
    );
  }

  @CaptureSpan()
  public static override async getUsernameFromUserId(data: {
    authToken: string;
    userId: string;
    projectId: ObjectID;
  }): Promise<string | null> {
    logger.debug("Getting username from user ID with data:", {
      projectId: data.projectId.toString(),
      userId: data.userId,
    });
    logger.debug(data);

    // Get valid access token
    const accessToken: string = await this.getValidAccessToken({
      authToken: data.authToken,
      projectId: data.projectId,
    });

    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.get<JSONObject>({
        url: URL.fromString(
          MicrosoftTeamsHosts.getGraphUrl(`/users/${data.userId}`),
        ),
        headers: {
          Authorization: `Bearer ${accessToken}`,
          "Content-Type": "application/json",
        },
      });

    logger.debug("Response from Microsoft Graph API for getting user info:");
    logger.debug(response);

    if (response instanceof HTTPErrorResponse) {
      logger.error("Error response from Microsoft Graph API:", {
        projectId: data.projectId.toString(),
        userId: data.userId,
      });
      logger.error(response);
      throw response;
    }

    const userData: JSONObject = response.data;
    const username: string =
      (userData["displayName"] as string) ||
      (userData["userPrincipalName"] as string);

    logger.debug("Username obtained:");
    logger.debug(username);
    return username;
  }

  @CaptureSpan()
  public static override async sendDirectMessageToUser(data: {
    authToken: string;
    workspaceUserId: string;
    messageBlocks: Array<WorkspaceMessageBlock>;
  }): Promise<void> {
    // Send direct message to user via Microsoft Graph API
    const adaptiveCard: JSONObject = this.buildAdaptiveCardFromMessageBlocks({
      messageBlocks: data.messageBlocks,
    });

    const chatMessage: JSONObject = {
      body: {
        contentType: "html",
        content: this.convertAdaptiveCardToHtml(adaptiveCard),
      },
      attachments: [
        {
          contentType: "application/vnd.microsoft.card.adaptive",
          content: adaptiveCard,
        },
      ],
    };

    await API.post({
      url: URL.fromString(
        MicrosoftTeamsHosts.getGraphUrl(
          `/chats/${data.workspaceUserId}/messages`,
        ),
      ),
      data: chatMessage,
      headers: {
        Authorization: `Bearer ${data.authToken}`,
        "Content-Type": "application/json",
      },
    });
  }

  /*
   * Sends a 1:1 message to a Teams user as the OneUptime bot, addressed by the
   * user's Microsoft Entra object id (which is what WorkspaceUserAuthToken
   * stores as workspaceUserId).
   *
   * This cannot go through sendDirectMessageToUser above: that method posts to
   * Graph's /chats/{chatId}/messages, which needs an existing chat id and a
   * delegated token. A personal chat between the bot and the user may not
   * exist yet, so this uses the Bot Framework's createConversation, which
   * resolves (or creates) the 1:1 conversation from the member's Entra id -
   * provided the OneUptime app is installed for that user. When the personal
   * chat was already captured from a bot activity, it is reused instead, which
   * also preserves the regional serviceUrl captured with it.
   *
   * Says where the card landed - the personal chat, the activity's id and
   * the service the chat is at - so it can be edited later (updateMessage),
   * or null when Teams did not say.
   */
  @CaptureSpan()
  public static async sendDirectMessageToUserAsBot(data: {
    projectId: ObjectID;
    workspaceUserId: string;
    messageBlocks: Array<WorkspaceMessageBlock>;
    /*
     * What the notification of the message says (the card's summary): a
     * page notifies, so it says something readable, not "sent a card".
     */
    text?: string | undefined;
  }): Promise<WorkspaceDirectMessageLocation | null> {
    /*
     * Sent for one project, so its buttons carry it (MicrosoftTeamsCardProject):
     * in an organization connected to several projects, a press of one - a
     * public note's Approve, which names no record - is read there.
     */
    const adaptiveCard: JSONObject = MicrosoftTeamsCardProject.markCard(
      this.buildAdaptiveCardFromMessageBlocks({
        messageBlocks: data.messageBlocks,
      }),
      data.projectId.toString(),
    );

    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth || !projectAuth.miscData) {
      throw new BadDataException(
        "Microsoft Teams integration not found for this project",
      );
    }

    const miscData: MicrosoftTeamsMiscData =
      projectAuth.miscData as MicrosoftTeamsMiscData;

    const tenantId: string | undefined = projectAuth.workspaceProjectId;

    if (!tenantId) {
      throw new BadDataException(
        "Tenant ID not found in Microsoft Teams integration",
      );
    }

    if (!MicrosoftTeamsAppClientId) {
      throw new BadDataException(
        "Microsoft Teams App Client ID not configured",
      );
    }

    /*
     * Prefer a personal chat that was already captured from a bot activity:
     * it is known-deliverable and carries the regional serviceUrl.
     */
    const capturedPersonalChat: MicrosoftTeamsChat | undefined = Object.values(
      miscData.availableChats || {},
    ).find((chat: MicrosoftTeamsChat) => {
      return (
        chat.chatType === "personal" &&
        (chat.memberAadObjectIds || []).includes(data.workspaceUserId)
      );
    });

    if (capturedPersonalChat) {
      const thread: WorkspaceThread = await this.sendAdaptiveCardToChat({
        chatId: capturedPersonalChat.id,
        projectId: data.projectId,
        adaptiveCard: adaptiveCard,
        ...(data.text ? { summary: data.text } : {}),
      });

      // The service it was sent to: the chat's, else the cloud's default.
      return thread?.threadId && thread.channel?.id
        ? {
            channelId: thread.channel.id,
            messageId: thread.threadId,
            serviceUrl:
              capturedPersonalChat.serviceUrl ||
              MicrosoftTeamsServiceUrl.getDefault(),
          }
        : null;
    }

    /*
     * No captured personal chat - create (or resolve) the 1:1 conversation
     * proactively. A regional serviceUrl captured from any prior activity is
     * preferred; the commercial-cloud global endpoint is the fallback. Only
     * Microsoft hosts are considered (see MicrosoftTeamsServiceUrl).
     */
    const serviceUrl: string = MicrosoftTeamsServiceUrl.firstTrustedOrDefault([
      ...Object.values(miscData.availableChats || {}).map(
        (chat: MicrosoftTeamsChat) => {
          return chat.serviceUrl;
        },
      ),
      ...Object.values(miscData.installedTeams || {}).map(
        (team: MicrosoftTeamsInstalledTeam) => {
          return team.serviceUrl;
        },
      ),
    ]);

    const adapter: CloudAdapter = this.getBotAdapter();

    const conversationParameters: ConversationParameters = {
      isGroup: false,
      // 28:<appId> is the Teams-side bot account id.
      bot: {
        id: `28:${MicrosoftTeamsAppClientId}`,
        name: "OneUptime Bot",
      },
      // Teams accepts the member's Microsoft Entra object id here.
      members: [
        {
          id: data.workspaceUserId,
          name: "",
        },
      ],
      tenantId: tenantId,
      channelData: {
        tenant: {
          id: tenantId,
        },
      },
    };

    // Where the card landed, as the conversation it was sent in names it.
    let sent: WorkspaceDirectMessageLocation | null = null;

    try {
      await adapter.createConversationAsync(
        MicrosoftTeamsAppClientId,
        "msteams",
        serviceUrl,
        undefined as unknown as string,
        conversationParameters,
        async (context: TurnContext) => {
          const message: Partial<Activity> = MessageFactory.attachment({
            contentType: "application/vnd.microsoft.card.adaptive",
            content: adaptiveCard,
          });

          if (data.text) {
            message.summary = data.text;
          }

          const response: ResourceResponse | undefined =
            await context.sendActivity(message);

          const conversationId: unknown = context.activity?.conversation?.id;
          const activityServiceUrl: unknown = context.activity?.serviceUrl;

          if (
            typeof conversationId === "string" &&
            conversationId &&
            response?.id
          ) {
            sent = {
              channelId: conversationId,
              messageId: response.id,
              serviceUrl:
                typeof activityServiceUrl === "string" && activityServiceUrl
                  ? activityServiceUrl
                  : serviceUrl,
            };
          }
        },
      );
    } catch (error) {
      logger.error(
        "Error sending Microsoft Teams direct message via Bot Framework:",
        {
          projectId: data.projectId.toString(),
        },
      );
      logger.error(error);

      /*
       * Microsoft's roster rejection is meaningless to the person being paged.
       * For a 1:1 conversation it means the OneUptime app is not installed for
       * this user, so say exactly that.
       */
      if (this.isBotNotInConversationRosterError(error)) {
        throw new BadDataException(
          "The OneUptime app is not installed for this Microsoft Teams user. Ask them to add the OneUptime app in Microsoft Teams (personal scope) so the bot can message them directly.",
        );
      }

      throw error;
    }

    return sent;
  }

  @CaptureSpan()
  public static override async createChannelsIfDoesNotExist(data: {
    authToken: string;
    channelNames: Array<string>;
    projectId: ObjectID;
    teamId: string; // Required team ID
  }): Promise<Array<WorkspaceChannel>> {
    logger.debug("Creating channels if they do not exist with data:");
    logger.debug(data);

    const workspaceChannels: Array<WorkspaceChannel> = [];

    for (const channelName of data.channelNames) {
      /*
       * Normalize channel name: replace spaces with hyphens, then strip
       * characters not valid in Teams channel names (e.g. #, %, &, *, etc.).
       */
      const normalizedChannelName: string = channelName
        .replace(/\s+/g, "-")
        .replace(/[^a-zA-Z0-9\-_]/g, "");

      // Check if channel exists
      const existingChannel: WorkspaceChannel | null =
        await this.getWorkspaceChannelByName({
          authToken: data.authToken,
          channelName: normalizedChannelName,
          projectId: data.projectId,
          teamId: data.teamId,
        });

      if (existingChannel) {
        logger.debug(`Channel ${channelName} already exists.`);
        workspaceChannels.push(existingChannel);
        continue;
      }

      logger.debug(`Channel ${channelName} does not exist. Creating channel.`);
      const createChannelData: {
        authToken: string;
        channelName: string;
        projectId: ObjectID;
        teamId: string;
      } = {
        authToken: data.authToken,
        channelName: normalizedChannelName,
        projectId: data.projectId,
        teamId: data.teamId,
      };

      const channel: WorkspaceChannel =
        await this.createChannel(createChannelData);

      if (channel) {
        logger.debug(`Channel ${channelName} created successfully.`);
        workspaceChannels.push(channel);
      }
    }

    logger.debug("Channels created or found:");
    logger.debug(workspaceChannels);
    return workspaceChannels;
  }

  /*
   * Whether Microsoft Graph refused a new channel's name because a channel
   * of the team has it already - one in use, or one deleted in the last 30
   * days: Microsoft Teams keeps a deleted channel's name until it is gone
   * for good. Graph answers 400 BadRequest, "Channel name already existed,
   * please use other name.", inner code NameAlreadyExists. Read off the
   * response's fields rather than its class: an error from another realm
   * (the botbuilder test harness) is not an HTTPErrorResponse there.
   */
  public static override isChannelNameTakenError(error: unknown): boolean {
    const statusCode: unknown = (error as { statusCode?: unknown } | null)
      ?.statusCode;

    if (statusCode !== 400 && statusCode !== 409) {
      return false;
    }

    let body: string = "";

    try {
      body = JSON.stringify(
        (error as { data?: unknown; jsonData?: unknown }).data ??
          (error as { jsonData?: unknown }).jsonData ??
          "",
      );
    } catch {
      body = "";
    }

    const text: string =
      `${body} ${WorkspaceBase.getSendErrorMessage(error)}`.toLowerCase();

    return (
      text.includes("namealreadyexists") || text.includes("name already exist")
    );
  }

  /*
   * The name Microsoft Teams creates a channel by: characters not valid in
   * Teams channel names are stripped, and its case and spaces are kept.
   */
  public static getChannelNameToCreate(channelName: string): string {
    return channelName.replace(/[^a-zA-Z0-9\-_\s]/g, "");
  }

  /*
   * A channel's name is its team's own, and names a team creates by the
   * same name, whatever their case, are one channel of that team. Microsoft
   * does not say whether a team takes "Incidents-inc-9" beside
   * "incidents-inc-9", but each of its channels is a folder of the team's
   * SharePoint site, whose names are case-insensitive, and channels are
   * found by name case-insensitively here (getWorkspaceChannelByName). Two
   * rules that share one channel lose nothing; a second name Graph refuses
   * (NameAlreadyExists) loses the channel created for the first.
   */
  public static override isSameChannelToCreate(
    channel: WorkspaceChannelToCreate,
    otherChannel: WorkspaceChannelToCreate,
  ): boolean {
    return (
      channel.teamId === otherChannel.teamId &&
      this.getChannelNameToCreate(channel.channelName).toLowerCase() ===
        this.getChannelNameToCreate(otherChannel.channelName).toLowerCase()
    );
  }

  @CaptureSpan()
  public static override async createChannel(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
    teamId: string; // Required team ID
    isPrivate?: boolean;
  }): Promise<WorkspaceChannel> {
    const teamId: string = data.teamId;

    /*
     * As Microsoft Teams creates it (getChannelNameToCreate). A rule's
     * channel arrives named so already (WorkspaceChannelName), and no longer
     * than Teams' 50 characters.
     */
    data.channelName = this.getChannelNameToCreate(data.channelName);

    // Get valid access token
    const accessToken: string = await this.getValidAccessToken({
      authToken: data.authToken,
      projectId: data.projectId,
    });

    const channelPayload: JSONObject = {
      displayName: data.channelName,
      description: `OneUptime notifications for ${data.channelName}`,
      membershipType: data.isPrivate ? "private" : "standard",
    };

    logger.debug("Creating Teams channel with payload:");
    logger.debug(channelPayload);

    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.post({
        url: URL.fromString(
          MicrosoftTeamsHosts.getGraphUrl(`/teams/${teamId}/channels`),
        ),
        data: channelPayload,
        headers: {
          Authorization: `Bearer ${accessToken}`,
          "Content-Type": "application/json",
        },
      });

    if (response instanceof HTTPErrorResponse) {
      logger.error("Error response from Microsoft Graph API:");
      logger.error(response);
      throw response;
    }

    const channelData: JSONObject = response.data;
    const channel: WorkspaceChannel = {
      id: channelData["id"] as string,
      name: channelData["displayName"] as string,
      workspaceType: WorkspaceType.MicrosoftTeams,
      teamId: data.teamId,
    };

    logger.debug("Channel created successfully:");
    logger.debug(channel);

    return channel;
  }

  @CaptureSpan()
  public static override async getWorkspaceChannelFromChannelName(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
    teamId: string;
  }): Promise<WorkspaceChannel> {
    const channel: WorkspaceChannel | null =
      await this.getWorkspaceChannelByName({
        authToken: data.authToken,
        channelName: data.channelName,
        projectId: data.projectId,
        teamId: data.teamId,
      });

    if (!channel) {
      throw new BadDataException("Channel not found.");
    }

    return channel;
  }

  @CaptureSpan()
  public static async getWorkspaceChannelByName(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
    teamId: string;
  }): Promise<WorkspaceChannel | null> {
    if (!data.projectId) {
      throw new BadDataException(
        "projectId is required to get Microsoft Teams channel by name",
      );
    }

    if (!data.teamId) {
      throw new BadDataException(
        "teamId is required to get Microsoft Teams channel by name",
      );
    }

    if (!data.channelName) {
      throw new BadDataException(
        "channelName is required to get Microsoft Teams channel by name",
      );
    }

    logger.debug(`Getting workspace channel by name: ${data.channelName}`);

    // Get project auth to get available teams
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth?.miscData) {
      logger.error("Microsoft Teams integration not found for this project");
      throw new BadDataException(
        "Microsoft Teams integration not found for this project",
      );
    }

    // Get valid access token
    const accessToken: string | null = await this.getValidAccessToken({
      authToken: data.authToken,
      projectId: data.projectId,
    });

    // Get channels for this team
    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.get({
        url: URL.fromString(
          MicrosoftTeamsHosts.getGraphUrl(`/teams/${data.teamId}/channels`),
        ),
        headers: {
          Authorization: `Bearer ${accessToken}`,
          "Content-Type": "application/json",
        },
      });

    if (response instanceof HTTPErrorResponse) {
      logger.error("Error response from Microsoft Graph API:");
      logger.error(response);
      throw response;
    }

    const channelsData: JSONObject = response.data;
    const channels: Array<JSONObject> =
      (channelsData["value"] as Array<JSONObject>) || [];

    logger.debug(`Found ${channels.length} channels from API`);

    const channelName: string = data.channelName.toLowerCase();

    for (const channelData of channels) {
      const displayName: string | undefined = channelData[
        "displayName"
      ] as string;
      if (!displayName) {
        continue;
      }
      const apiChannelName: string = displayName.toLowerCase();
      logger.debug(
        `Comparing channel '${apiChannelName}' with requested '${channelName}'`,
      );
      if (apiChannelName === channelName) {
        const foundChannel: WorkspaceChannel = {
          id: `${channelData["id"]}`,
          name: displayName,
          workspaceType: WorkspaceType.MicrosoftTeams,
          teamId: data.teamId,
          membershipType: channelData["membershipType"] as string | undefined,
        };
        logger.debug(`Channel match found: ${JSON.stringify(foundChannel)}`);
        return foundChannel;
      }
    }

    logger.debug(`No channel found with name: ${data.channelName}`);
    return null;
  }

  /*
   * Posts a message in each channel and chat it names, as the project's
   * bot. Each post is recorded for the platform's operator
   * (WorkspaceChannelPosts): a success or a failure for every channel or
   * chat it was posted in or not - one that could not be found or read
   * among them - and, when the message fails as a whole before every one
   * was tried (it names no team), a failure for each left.
   */
  @CaptureSpan()
  public static override async sendMessage(data: {
    workspaceMessagePayload: WorkspaceMessagePayload;
    authToken: string;
    userId: string;
    projectId: ObjectID;
  }): Promise<WorkspaceSendMessageResponse> {
    const posts: WorkspaceChannelPosts = new WorkspaceChannelPosts({
      workspaceType: WorkspaceType.MicrosoftTeams,
      payload: data.workspaceMessagePayload,
    });

    try {
      return await this.postMessageInChannels(data, posts);
    } catch (err) {
      posts.recordRestAsFailed();
      throw err;
    }
  }

  private static async postMessageInChannels(
    data: {
      workspaceMessagePayload: WorkspaceMessagePayload;
      authToken: string;
      userId: string;
      projectId: ObjectID;
    },
    posts: WorkspaceChannelPosts,
  ): Promise<WorkspaceSendMessageResponse> {
    logger.debug("=== MicrosoftTeamsUtil.sendMessage called ===", {
      projectId: data.projectId.toString(),
    });
    logger.debug("Sending message to Microsoft Teams with data:");
    logger.debug(data);

    /*
     * Teams adaptive cards have a ~28KB payload limit.
     * Split message blocks into chunks of 40 to avoid hitting the limit.
     *
     * A screenshot in the message's Markdown is shown as an image of its
     * own, where the Markdown had it (WorkspaceInlineImages). Each card that
     * shows one is built a second time with each image as its alt text, to
     * send instead if Teams refuses the first.
     */
    const maxBlocksPerCard: number = 40;
    const allMessageBlocks: Array<WorkspaceMessageBlock> =
      WorkspaceInlineImages.splitMessageBlocks(
        data.workspaceMessagePayload.messageBlocks,
      );

    const adaptiveCards: Array<JSONObject> = [];
    const adaptiveCardsWithoutImages: Array<JSONObject | null> = [];

    for (
      let i: number = 0;
      i < Math.max(allMessageBlocks.length, 1);
      i += maxBlocksPerCard
    ) {
      const chunk: Array<WorkspaceMessageBlock> = allMessageBlocks.slice(
        i,
        i + maxBlocksPerCard,
      );
      const adaptiveCard: JSONObject = this.buildAdaptiveCardFromMessageBlocks({
        messageBlocks: chunk,
        showInlineImages: true,
      });

      adaptiveCards.push(adaptiveCard);
      adaptiveCardsWithoutImages.push(
        MicrosoftTeamsInlineImages.hasImage(adaptiveCard)
          ? this.buildAdaptiveCardFromMessageBlocks({ messageBlocks: chunk })
          : null,
      );
    }

    logger.debug(
      `Built ${adaptiveCards.length} adaptive card(s) from ${allMessageBlocks.length} message blocks`,
    );

    const workspaceChannelsToPostTo: Array<WorkspaceChannel> = [];

    logger.debug(
      `Processing ${data.workspaceMessagePayload.channelNames.length} channel names`,
    );
    logger.debug(
      `Channel names: ${JSON.stringify(data.workspaceMessagePayload.channelNames)}`,
    );

    /*
     * Declared before destination resolution so that a destination we cannot
     * even resolve is reported as an error. Silently skipping it made a
     * typo'd or deleted channel look like a successful send.
     */
    const workspaceMessageResponse: WorkspaceSendMessageResponse = {
      threads: [],
      workspaceType: WorkspaceType.MicrosoftTeams,
      errors: [],
    };

    // Resolve channel names
    for (const channelName of data.workspaceMessagePayload.channelNames) {
      logger.debug(`Attempting to resolve channel name: ${channelName}`);

      if (!data.workspaceMessagePayload.teamId) {
        throw new BadDataException(
          "Team ID is required to resolve channel names.",
        );
      }

      const channel: WorkspaceChannel | null =
        await this.getWorkspaceChannelByName({
          authToken: data.authToken,
          channelName: channelName,
          projectId: data.projectId,
          teamId: data.workspaceMessagePayload.teamId,
        });

      if (channel) {
        logger.debug(
          `Channel resolved successfully: ${JSON.stringify(channel)}`,
        );
        workspaceChannelsToPostTo.push(channel);
      } else {
        logger.warn(`Channel not found: ${channelName}`);
        posts.recordChannelNotFound();
        workspaceMessageResponse.errors!.push({
          channel: {
            id: "",
            name: channelName,
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: data.workspaceMessagePayload.teamId,
          },
          error: WorkspaceChannelNotFound.getReason({
            workspaceType: WorkspaceType.MicrosoftTeams,
            channelName: channelName,
          }),
          // The rule's channel takes none of its posts (#12939).
          refusal: {
            scope: WorkspacePostRefusalScope.Channel,
            code: "ChannelNotFound",
          },
        });
      }
    }

    logger.debug("=== Starting message sending loop ===");
    logger.debug(
      `Total channels to post to: ${workspaceChannelsToPostTo.length}`,
    );
    logger.debug(`Channels: ${JSON.stringify(workspaceChannelsToPostTo)}`);

    // Add channels by ID
    for (const channelId of data.workspaceMessagePayload.channelIds) {
      if (!data.workspaceMessagePayload.teamId) {
        throw new BadDataException(
          "Team ID is required to resolve channel IDs.",
        );
      }

      try {
        logger.debug(`Getting channel info for channel ID: ${channelId}`);
        const channel: WorkspaceChannel =
          await this.getWorkspaceChannelFromChannelId({
            authToken: data.authToken,
            channelId: channelId,
            projectId: data.projectId,
            teamId: data.workspaceMessagePayload.teamId,
          });
        logger.debug(`Channel info obtained: ${JSON.stringify(channel)}`);
        workspaceChannelsToPostTo.push(channel);
      } catch (err) {
        logger.error(
          `Error getting channel info for channel ID ${channelId}:`,
          {
            projectId: data.projectId.toString(),
            channelId: channelId,
          },
        );
        logger.error(err);
        // Not posted in - unless it is a channel the message is not for.
        posts.recordChannelNotFound(channelId);
        workspaceMessageResponse.errors!.push({
          channel: {
            id: channelId,
            name: channelId,
            workspaceType: WorkspaceType.MicrosoftTeams,
            teamId: data.workspaceMessagePayload.teamId,
          },
          error: this.describeError(err),
        });
      }
    }

    /*
     * A channel the message is not for: the one a note it repeats was
     * saved from (WorkspaceMessagePayload.exceptChannelIds) - named here
     * by its name too, so it is left out once the name is resolved.
     */
    const exceptChannelIds: Array<string> =
      data.workspaceMessagePayload.exceptChannelIds || [];

    if (exceptChannelIds.length > 0) {
      for (
        let index: number = workspaceChannelsToPostTo.length - 1;
        index >= 0;
        index--
      ) {
        if (exceptChannelIds.includes(workspaceChannelsToPostTo[index]!.id)) {
          workspaceChannelsToPostTo.splice(index, 1);
        }
      }
    }

    logger.debug("=== Starting message sending loop ===");
    logger.debug(
      `Total channels to post to: ${workspaceChannelsToPostTo.length}`,
    );
    logger.debug(`Channels: ${JSON.stringify(workspaceChannelsToPostTo)}`);

    for (const channel of workspaceChannelsToPostTo) {
      const post: WorkspaceChannelPost = posts.startPost();

      try {
        logger.debug(
          `Attempting to send message to channel: ${JSON.stringify(channel)}`,
        );

        if (!data.workspaceMessagePayload.teamId) {
          throw new BadDataException(
            "Team ID is required to send messages to channels.",
          );
        }

        const replyToMessageId: string | undefined =
          data.workspaceMessagePayload.replyToMessageIdByChannelId?.[
            channel.id
          ] || data.workspaceMessagePayload.replyToMessageId;

        const sendChunksToChannel: (
          targetReplyToMessageId: string | undefined,
        ) => Promise<WorkspaceThread | undefined> = async (
          targetReplyToMessageId: string | undefined,
        ): Promise<WorkspaceThread | undefined> => {
          let firstChunk: WorkspaceThread | undefined;
          let lastChunk: WorkspaceThread | undefined;

          for (let index: number = 0; index < adaptiveCards.length; index++) {
            lastChunk = await this.sendCardShowingImagesIfTeamsTakesThem({
              adaptiveCard: adaptiveCards[index]!,
              adaptiveCardWithoutImages: adaptiveCardsWithoutImages[index]!,
              destination: channel.id,
              send: (adaptiveCard: JSONObject): Promise<WorkspaceThread> => {
                return this.sendAdaptiveCardToChannel({
                  authToken: data.authToken,
                  teamId: data.workspaceMessagePayload.teamId!,
                  workspaceChannel: channel,
                  adaptiveCard: adaptiveCard,
                  projectId: data.projectId,
                  summary: data.workspaceMessagePayload.text,
                  replyToMessageId: targetReplyToMessageId,
                });
              },
            });

            if (!firstChunk) {
              firstChunk = lastChunk;
            }
          }

          if (
            firstChunk &&
            lastChunk &&
            firstChunk.threadId &&
            firstChunk.threadId !== lastChunk.threadId
          ) {
            return {
              ...lastChunk,
              firstThreadId: firstChunk.threadId,
            };
          }

          return lastChunk;
        };

        // Send each adaptive card chunk to the channel
        let lastThread: WorkspaceThread | undefined;

        try {
          lastThread = await sendChunksToChannel(replyToMessageId);
        } catch (replyErr) {
          if (!replyToMessageId || !this.isMessageGoneError(replyErr)) {
            throw replyErr;
          }

          logger.warn(
            `Microsoft Teams thread root ${replyToMessageId} in channel ${channel.id} was not found; posting top-level instead.`,
            {
              projectId: data.projectId.toString(),
              channelId: channel.id,
            },
          );

          lastThread = await sendChunksToChannel(undefined);

          if (lastThread) {
            lastThread = {
              ...lastThread,
              fellBackFromDeletedThread: true,
            };
          }
        }

        post.succeeded();

        if (lastThread) {
          logger.debug(
            `Message sent successfully to channel ${channel.name}, thread: ${JSON.stringify(lastThread)}`,
          );
          workspaceMessageResponse.threads.push(lastThread);
        }
      } catch (e) {
        post.failed();
        logger.error(`Error sending message to channel ID ${channel.id}:`, {
          projectId: data.projectId.toString(),
          channelId: channel.id,
        });
        logger.error(e);

        const refusal: WorkspacePostRefusal | null =
          WorkspacePostRefusalUtil.ofMicrosoftTeams(e);

        workspaceMessageResponse.errors!.push({
          channel: channel,
          error: this.describeError(e),
          ...(refusal ? { refusal: refusal } : {}),
        });
      }
    }

    // Send to Teams chats (group / personal chats the OneUptime app was added to).
    const chatIdsToPostTo: Array<string> =
      data.workspaceMessagePayload.chatIds || [];

    if (chatIdsToPostTo.length > 0) {
      logger.debug(`Processing ${chatIdsToPostTo.length} chat ids`);

      const availableChats: Record<string, MicrosoftTeamsChat> =
        await this.getChatsForProject({
          projectId: data.projectId,
        });

      for (const chatId of chatIdsToPostTo) {
        const chatAsChannel: WorkspaceChannel = {
          id: chatId,
          name: availableChats[chatId]?.name || chatId,
          workspaceType: WorkspaceType.MicrosoftTeams,
        };

        const post: WorkspaceChannelPost = posts.startPost();

        try {
          let lastThread: WorkspaceThread | undefined;
          for (let index: number = 0; index < adaptiveCards.length; index++) {
            lastThread = await this.sendCardShowingImagesIfTeamsTakesThem({
              adaptiveCard: adaptiveCards[index]!,
              adaptiveCardWithoutImages: adaptiveCardsWithoutImages[index]!,
              destination: chatId,
              send: (adaptiveCard: JSONObject): Promise<WorkspaceThread> => {
                return this.sendAdaptiveCardToChat({
                  chatId: chatId,
                  adaptiveCard: adaptiveCard,
                  projectId: data.projectId,
                  summary: data.workspaceMessagePayload.text,
                });
              },
            });
          }

          post.succeeded();

          if (lastThread) {
            logger.debug(
              `Message sent successfully to chat ${chatAsChannel.name}, thread: ${JSON.stringify(lastThread)}`,
            );
            workspaceMessageResponse.threads.push(lastThread);
          }
        } catch (e) {
          post.failed();
          logger.error(`Error sending message to chat ID ${chatId}:`, {
            projectId: data.projectId.toString(),
            chatId: chatId,
          });
          logger.error(e);

          const refusal: WorkspacePostRefusal | null =
            WorkspacePostRefusalUtil.ofMicrosoftTeams(e);

          workspaceMessageResponse.errors!.push({
            channel: chatAsChannel,
            error: this.describeError(e),
            ...(refusal ? { refusal: refusal } : {}),
          });
        }
      }
    }

    logger.debug("=== Message sending completed ===");
    logger.debug(
      `Final thread count: ${workspaceMessageResponse.threads.length}`,
    );
    logger.debug(`Final response: ${JSON.stringify(workspaceMessageResponse)}`);

    return workspaceMessageResponse;
  }

  /*
   * Sends a card that may show images. When Teams refuses it in a way the
   * images can have caused (MicrosoftTeamsInlineImages), the same card with
   * each image as its alt text is sent instead; a card without images, or a
   * refusal for anything else, is the caller's to handle as before.
   */
  private static async sendCardShowingImagesIfTeamsTakesThem(data: {
    adaptiveCard: JSONObject;
    adaptiveCardWithoutImages: JSONObject | null;
    destination: string;
    send: (adaptiveCard: JSONObject) => Promise<WorkspaceThread>;
  }): Promise<WorkspaceThread> {
    try {
      return await data.send(data.adaptiveCard);
    } catch (error) {
      if (
        !data.adaptiveCardWithoutImages ||
        !MicrosoftTeamsInlineImages.mayBeRefusedForImages(error)
      ) {
        throw error;
      }

      logger.warn(
        `Microsoft Teams refused a card with images for ${data.destination} (${MicrosoftTeamsReplies.describeError(error)}); sending it with each image as its alt text.`,
      );

      return await data.send(data.adaptiveCardWithoutImages);
    }
  }

  @CaptureSpan()
  public static async sendAdaptiveCardToChannel(data: {
    authToken: string;
    teamId: string;
    workspaceChannel: WorkspaceChannel;
    adaptiveCard: JSONObject;
    projectId: ObjectID;
    /*
     * Plain text: what a notification or the activity feed shows of the
     * card. Without it Teams says only that a card was sent.
     */
    summary?: string | undefined;
    // Thread root message ID in the channel to post as a reply under.
    replyToMessageId?: string | undefined;
  }): Promise<WorkspaceThread> {
    if (!data.projectId) {
      throw new BadDataException(
        "projectId is required to send Microsoft Teams adaptive card",
      );
    }

    if (!data.teamId) {
      throw new BadDataException(
        "teamId is required to send Microsoft Teams adaptive card",
      );
    }

    if (!data.workspaceChannel) {
      throw new BadDataException(
        "workspaceChannel is required to send Microsoft Teams adaptive card",
      );
    }

    if (!data.workspaceChannel.id) {
      throw new BadDataException(
        "workspaceChannel.id is required to send Microsoft Teams adaptive card",
      );
    }

    if (!data.adaptiveCard) {
      throw new BadDataException(
        "adaptiveCard is required to send Microsoft Teams adaptive card",
      );
    }

    logger.debug(
      `Sending adaptive card to channel via Bot Framework: ${data.workspaceChannel.name} (${data.workspaceChannel.id})`,
      {
        projectId: data.projectId.toString(),
        channelId: data.workspaceChannel.id,
        teamId: data.teamId,
      },
    );
    logger.debug(`Team ID: ${data.teamId}`);
    logger.debug(`Adaptive card: ${JSON.stringify(data.adaptiveCard)}`);

    /*
     * Declared out here so the catch block can tell a rejection we predicted
     * from one we could not, and word the error accordingly.
     */
    let installState: MicrosoftTeamsAppInstallState =
      MicrosoftTeamsAppInstallState.Unknown;
    let installStateCameFromGraph: boolean = false;

    try {
      // Get project auth to retrieve bot ID
      const projectAuth: WorkspaceProjectAuthToken | null =
        await WorkspaceProjectAuthTokenService.getProjectAuth({
          projectId: data.projectId,
          workspaceType: WorkspaceType.MicrosoftTeams,
        });

      if (!projectAuth || !projectAuth.miscData) {
        throw new BadDataException(
          "Microsoft Teams integration not found for this project",
        );
      }

      const miscData: MicrosoftTeamsMiscData =
        projectAuth.miscData as MicrosoftTeamsMiscData;
      if (!miscData.botId) {
        throw new BadDataException(
          "Bot ID not found in Microsoft Teams integration",
        );
      }

      const tenantId: string | undefined = projectAuth.workspaceProjectId;

      if (!tenantId) {
        throw new BadDataException(
          "Tenant ID not found in Microsoft Teams integration",
        );
      }

      // Check if app client ID is configured
      if (!MicrosoftTeamsAppClientId) {
        throw new BadDataException(
          "Microsoft Teams App Client ID not configured",
        );
      }

      logger.debug(`Using bot ID: ${miscData.botId}`);

      /*
       * Bots cannot post to shared channels at all, so fail with the reason
       * rather than letting Microsoft reject the send with a generic error.
       */
      if (data.workspaceChannel.membershipType === "shared") {
        throw new BadDataException(
          `"${data.workspaceChannel.name}" is a shared channel, and Microsoft Teams does not allow bots to post in shared channels. Please pick a standard or private channel instead.`,
        );
      }

      /*
       * Preflight. Channels are discovered with tenant-wide Graph application
       * permissions, which see every team regardless of installation — so
       * reaching this point proves nothing about whether we can actually post.
       *
       * An install we recorded from a bot activity is the cheap positive
       * signal, and it also carries the serviceUrl this send needs. When we
       * have no record we ask Graph rather than assuming: absence from
       * installedTeams used to be reported to admins as "the app is not
       * installed", which is a claim install events alone cannot support (they
       * only arrive for installs that happened while OneUptime was reachable).
       * Only a verified negative refuses the send; anything we cannot verify
       * goes to Microsoft, which is the real authority.
       */
      const installedTeam: MicrosoftTeamsInstalledTeam | undefined =
        this.indexInstalledTeamsByGraphTeamId(miscData.installedTeams)[
          data.teamId
        ];

      if (installedTeam) {
        installState = MicrosoftTeamsAppInstallState.Installed;
      } else {
        installState = await this.isAppInstalledInTeam({
          authToken: data.authToken,
          projectId: data.projectId,
          teamId: data.teamId,
        });
        installStateCameFromGraph = true;

        if (installState === MicrosoftTeamsAppInstallState.NotInstalled) {
          throw new BadDataException(
            this.getBotNotInTeamMessage({
              channelName: data.workspaceChannel.name,
              membershipType: data.workspaceChannel.membershipType,
            }),
          );
        }
      }

      // Get Bot Framework adapter
      const adapter: CloudAdapter = this.getBotAdapter();

      // Create conversation reference for the channel
      const conversationReference: ConversationReference = {
        bot: {
          id: MicrosoftTeamsAppClientId,
          name: "OneUptime Bot",
        },
        conversation: {
          id: data.replyToMessageId
            ? `${data.workspaceChannel.id};messageid=${data.replyToMessageId}`
            : data.workspaceChannel.id,
          name: data.workspaceChannel.name,
          isGroup: true,
          conversationType: "channel",
          tenantId: tenantId,
        },
        channelId: "msteams",
        /*
         * Fallback is the commercial-cloud global endpoint; the serviceUrl
         * captured from the install event is preferred (required for GCC/DoD),
         * matching what sendAdaptiveCardToChat already does. A stored URL
         * that is not a Microsoft host is refused.
         */
        serviceUrl: MicrosoftTeamsServiceUrl.resolve(installedTeam?.serviceUrl),
      };

      logger.debug(
        `Conversation reference: ${JSON.stringify(conversationReference)}`,
      );

      // Send proactive message using Bot Framework
      let messageId: string = "";

      await adapter.continueConversationAsync(
        MicrosoftTeamsAppClientId,
        conversationReference,
        async (context: TurnContext) => {
          logger.debug("Sending adaptive card as proactive message");

          // Create message with adaptive card attachment
          const message: Partial<Activity> = MessageFactory.attachment({
            contentType: "application/vnd.microsoft.card.adaptive",
            content: data.adaptiveCard,
          });

          if (data.summary) {
            message.summary = data.summary;
          }

          const response: ResourceResponse | undefined =
            await context.sendActivity(message);

          messageId = response?.id || "";

          logger.debug(`Message sent with ID: ${messageId}`);
        },
      );

      const thread: WorkspaceThread = {
        channel: data.workspaceChannel,
        threadId: messageId,
      };

      logger.debug(
        `Created thread via Bot Framework: ${JSON.stringify(thread)}`,
      );
      return thread;
    } catch (error) {
      logger.error("Error sending adaptive card via Bot Framework:", {
        projectId: data.projectId.toString(),
        channelId: data.workspaceChannel.id,
        teamId: data.teamId,
      });
      logger.error(error);

      /*
       * Microsoft's roster rejection is meaningless to an admin ("The bot is
       * not part of the conversation roster"). Replace it with something
       * actionable — but only claim the app is missing from the team when we
       * checked and it is. Otherwise the app can be installed exactly as
       * documented and still be told to install it, which is how this error
       * sent admins in circles.
       */
      if (this.isBotNotInConversationRosterError(error)) {
        /*
         * A local install record got us past the preflight without asking
         * Graph, and it can be stale — the app may have been removed from the
         * team since, and an uninstall event only reaches us if OneUptime was
         * reachable at the time. So confirm before wording the error. This is
         * the failure path, so the extra call costs nothing in normal operation.
         */
        let verifiedInstallState: MicrosoftTeamsAppInstallState = installState;

        if (!installStateCameFromGraph) {
          verifiedInstallState = await this.isAppInstalledInTeam({
            authToken: data.authToken,
            projectId: data.projectId,
            teamId: data.teamId,
          });
        }

        if (
          verifiedInstallState === MicrosoftTeamsAppInstallState.NotInstalled
        ) {
          throw new BadDataException(
            this.getBotNotInTeamMessage({
              channelName: data.workspaceChannel.name,
              membershipType: data.workspaceChannel.membershipType,
            }),
          );
        }

        throw new BadDataException(
          this.getRosterRejectionMessage({
            channelName: data.workspaceChannel.name,
            membershipType: data.workspaceChannel.membershipType,
            installState: verifiedInstallState,
            microsoftError: error,
          }),
        );
      }

      throw error;
    }
  }

  /*
   * The most recently active threads of a channel, raw Graph chatMessage
   * objects with their replies expanded, reactions included. Graph orders
   * threads by the last change anywhere in them — and adding a reaction is a
   * change — so the first page holds every thread that was just reacted to.
   *
   * Reads with the app token, which the ChannelMessage.Read.Group
   * resource-specific permission in the OneUptime Teams app lets into the
   * channels of teams the app is installed in. Throws on a Graph error.
   */
  @CaptureSpan()
  public static async getRecentChannelMessagesWithReplies(data: {
    authToken: string;
    projectId: ObjectID;
    teamId: string;
    channelId: string;
    top?: number | undefined;
  }): Promise<Array<JSONObject>> {
    if (!data.teamId || !data.channelId) {
      throw new BadDataException(
        "teamId and channelId are required to read Microsoft Teams channel messages",
      );
    }

    const accessToken: string = await this.getValidAccessToken({
      authToken: data.authToken,
      projectId: data.projectId,
    });

    const top: number = Math.min(Math.max(data.top || 50, 1), 50);

    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.get<JSONObject>({
        url: URL.fromString(
          MicrosoftTeamsHosts.getGraphUrl(
            `/teams/${encodeURIComponent(
              data.teamId,
            )}/channels/${encodeURIComponent(data.channelId)}/messages?$top=${top}&$expand=replies`,
          ),
        ),
        headers: {
          Authorization: `Bearer ${accessToken}`,
          "Content-Type": "application/json",
        },
      });

    if (response instanceof HTTPErrorResponse) {
      logger.error("Error reading Microsoft Teams channel messages:", {
        projectId: data.projectId.toString(),
        channelId: data.channelId,
        teamId: data.teamId,
      });
      logger.error(response);
      throw response;
    }

    return (
      ((response.jsonData as JSONObject)?.["value"] as
        | Array<JSONObject>
        | undefined) || []
    );
  }

  /*
   * A channel thread as a place to answer somebody in
   * (WorkspaceConnectRequestTeamsPlace): the thread's conversation
   * ("<channel>;messageid=<first message>"), the Bot Connector of the team
   * it is in, the tenant, and the person, to mention. Null when Microsoft
   * Teams is not set up for the project.
   */
  @CaptureSpan()
  public static async getChannelThreadPlace(data: {
    projectId: ObjectID;
    teamId: string;
    channelId: string;
    parentMessageId: string;
    // The person, by their Microsoft Entra object id, and their name.
    userTeamsId?: string | undefined;
    userName?: string | undefined;
  }): Promise<WorkspaceConnectRequestTeamsPlace | null> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    const tenantId: string | undefined = projectAuth?.workspaceProjectId;

    if (!projectAuth || !projectAuth.miscData || !tenantId) {
      return null;
    }

    const miscData: MicrosoftTeamsMiscData =
      projectAuth.miscData as MicrosoftTeamsMiscData;

    const installedTeam: MicrosoftTeamsInstalledTeam | undefined =
      this.indexInstalledTeamsByGraphTeamId(miscData.installedTeams)[
        data.teamId
      ];

    const place: WorkspaceConnectRequestTeamsPlace = {
      serviceUrl: MicrosoftTeamsServiceUrl.resolve(installedTeam?.serviceUrl),
      conversationId: `${data.channelId};messageid=${data.parentMessageId}`,
      conversationType: "channel",
      tenantId: tenantId,
    };

    if (data.userTeamsId) {
      place.userTeamsId = data.userTeamsId;
    }

    if (data.userName) {
      place.userName = data.userName;
    }

    return place;
  }

  /*
   * Posts a plain (markdown) message as a reply in a channel thread, as the
   * bot. `parentMessageId` is the id of the thread's first message.
   */
  @CaptureSpan()
  public static async sendTextReplyToChannelThread(data: {
    projectId: ObjectID;
    teamId: string;
    channelId: string;
    parentMessageId: string;
    text: string;
  }): Promise<void> {
    if (!MicrosoftTeamsAppClientId) {
      throw new BadDataException(
        "Microsoft Teams App Client ID not configured",
      );
    }

    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth || !projectAuth.miscData) {
      throw new BadDataException(
        "Microsoft Teams integration not found for this project",
      );
    }

    const tenantId: string | undefined = projectAuth.workspaceProjectId;

    if (!tenantId) {
      throw new BadDataException(
        "Tenant ID not found in Microsoft Teams integration",
      );
    }

    const miscData: MicrosoftTeamsMiscData =
      projectAuth.miscData as MicrosoftTeamsMiscData;

    const installedTeam: MicrosoftTeamsInstalledTeam | undefined =
      this.indexInstalledTeamsByGraphTeamId(miscData.installedTeams)[
        data.teamId
      ];

    const conversationReference: ConversationReference = {
      bot: {
        id: MicrosoftTeamsAppClientId,
        name: "OneUptime Bot",
      },
      conversation: {
        // A channel conversation id with ;messageid= addresses that thread.
        id: `${data.channelId};messageid=${data.parentMessageId}`,
        isGroup: true,
        conversationType: "channel",
        tenantId: tenantId,
      } as ConversationReference["conversation"],
      channelId: "msteams",
      serviceUrl: MicrosoftTeamsServiceUrl.resolve(installedTeam?.serviceUrl),
    };

    const adapter: CloudAdapter = this.getBotAdapter();

    await adapter.continueConversationAsync(
      MicrosoftTeamsAppClientId,
      conversationReference,
      async (context: TurnContext) => {
        await context.sendActivity({
          type: "message",
          text: data.text,
          textFormat: "markdown",
        });
      },
    );
  }

  /*
   * Posts an adaptive card into a conversation the bot was spoken to in -
   * a channel post's thread ("<channel>;messageid=<post>"), a group chat or
   * a personal chat - to answer a press after the fact, where it was made
   * (MicrosoftTeamsActionAnswer). The serviceUrl is the one that
   * conversation's activity came from; one that is not a Microsoft host is
   * refused for the default (MicrosoftTeamsServiceUrl).
   */
  @CaptureSpan()
  public static async sendCardToConversation(data: {
    conversationId: string;
    conversationType?: string | undefined;
    tenantId?: string | undefined;
    serviceUrl: string;
    card: JSONObject;
    summary?: string | undefined;
  }): Promise<void> {
    if (!MicrosoftTeamsAppClientId) {
      throw new BadDataException(
        "Microsoft Teams App Client ID not configured",
      );
    }

    const conversationReference: ConversationReference = {
      bot: {
        id: MicrosoftTeamsAppClientId,
        name: "OneUptime Bot",
      },
      conversation: {
        id: data.conversationId,
        isGroup: data.conversationType !== "personal",
        conversationType: data.conversationType || "channel",
        tenantId: data.tenantId,
      } as ConversationReference["conversation"],
      channelId: "msteams",
      serviceUrl: MicrosoftTeamsServiceUrl.resolve(data.serviceUrl),
    };

    const adapter: CloudAdapter = this.getBotAdapter();

    await adapter.continueConversationAsync(
      MicrosoftTeamsAppClientId,
      conversationReference,
      async (context: TurnContext) => {
        const message: Partial<Activity> = MessageFactory.attachment({
          contentType: "application/vnd.microsoft.card.adaptive",
          content: data.card,
        });

        if (data.summary) {
          message.summary = data.summary;
        }

        await context.sendActivity(message);
      },
    );
  }

  /*
   * Edits a card the bot posted, in place (Bot Framework updateActivity): the
   * post keeps its place in the channel or chat, and an edit notifies nobody.
   * Where the post is, as the Bot Framework addresses it:
   * getMessageConversationReference.
   */
  @CaptureSpan()
  public static override async updateMessage(data: {
    authToken: string;
    projectId: ObjectID;
    location: WorkspaceMessageLocation;
    messageId: string;
    messageBlocks: Array<WorkspaceMessageBlock>;
    text?: string | undefined;
  }): Promise<void> {
    const conversationReference: ConversationReference =
      await this.getMessageConversationReference({
        projectId: data.projectId,
        location: data.location,
        messageId: data.messageId,
        action: "update",
      });

    const adaptiveCard: JSONObject = this.buildAdaptiveCardFromMessageBlocks({
      messageBlocks: data.messageBlocks,
    });

    const adapter: CloudAdapter = this.getBotAdapter();

    await adapter.continueConversationAsync(
      MicrosoftTeamsAppClientId!,
      conversationReference,
      async (context: TurnContext) => {
        const update: Partial<Activity> = MessageFactory.attachment({
          contentType: "application/vnd.microsoft.card.adaptive",
          content: adaptiveCard,
        });

        update.id = data.messageId;

        if (data.text) {
          update.summary = data.text;
        }

        await context.updateActivity(update);
      },
    );
  }

  /*
   * Deletes a card the bot posted (Bot Framework deleteActivity), where the
   * post is as an edit finds it (getMessageConversationReference). A post
   * that is gone already (isMessageGoneError) was deleted.
   */
  @CaptureSpan()
  public static override async deleteMessage(data: {
    authToken: string;
    projectId: ObjectID;
    location: WorkspaceMessageLocation;
    messageId: string;
  }): Promise<void> {
    const conversationReference: ConversationReference =
      await this.getMessageConversationReference({
        projectId: data.projectId,
        location: data.location,
        messageId: data.messageId,
        action: "delete",
      });

    const adapter: CloudAdapter = this.getBotAdapter();

    try {
      await adapter.continueConversationAsync(
        MicrosoftTeamsAppClientId!,
        conversationReference,
        async (context: TurnContext) => {
          await context.deleteActivity(data.messageId);
        },
      );
    } catch (error) {
      if (this.isMessageGoneError(error)) {
        return;
      }

      throw error;
    }
  }

  /*
   * Where a post the bot made is, as the Bot Framework addresses it to edit
   * or delete it.
   *
   * A post the bot started in a channel is the root of its own thread, and is
   * addressed as that thread - "<channel id>;messageid=<post id>" - the same
   * way OneUptime's replies into a thread are (sendTextReplyToChannelThread).
   * A chat has no threads: the chat itself is the conversation. The
   * serviceUrl is the one captured when the app was installed in the team or
   * added to the chat, as for a new post - or, for a personal chat the bot
   * opened itself and never captured (sendDirectMessageToUserAsBot), the
   * one the chat was opened at, as the location names it. Either is held to
   * Microsoft's hosts (MicrosoftTeamsServiceUrl).
   */
  private static async getMessageConversationReference(data: {
    projectId: ObjectID;
    location: WorkspaceMessageLocation;
    messageId: string;
    // What is done to the post, for the refusal that says why it cannot be.
    action: "update" | "delete";
  }): Promise<ConversationReference> {
    if (!MicrosoftTeamsAppClientId) {
      throw new BadDataException(
        "Microsoft Teams App Client ID not configured",
      );
    }

    if (!data.location.channelId || !data.messageId) {
      throw new BadDataException(
        `A channel or chat and a message id are required to ${data.action} a Microsoft Teams message`,
      );
    }

    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth || !projectAuth.miscData) {
      throw new BadDataException(
        "Microsoft Teams integration not found for this project",
      );
    }

    const tenantId: string | undefined = projectAuth.workspaceProjectId;

    if (!tenantId) {
      throw new BadDataException(
        "Tenant ID not found in Microsoft Teams integration",
      );
    }

    const miscData: MicrosoftTeamsMiscData =
      projectAuth.miscData as MicrosoftTeamsMiscData;

    let conversation: ConversationReference["conversation"];
    let serviceUrl: string;

    if (data.location.isChat) {
      const chat: MicrosoftTeamsChat | undefined =
        miscData.availableChats?.[data.location.channelId];

      if (chat) {
        conversation = {
          id: chat.id,
          name: chat.name,
          isGroup: chat.chatType === "groupChat",
          conversationType: chat.chatType,
          tenantId: tenantId,
        } as ConversationReference["conversation"];
        serviceUrl = MicrosoftTeamsServiceUrl.resolve(chat.serviceUrl);
      } else if (data.location.serviceUrl) {
        // A personal chat the bot opened, at the service it was opened at.
        conversation = {
          id: data.location.channelId,
          isGroup: false,
          conversationType: "personal",
          tenantId: tenantId,
        } as ConversationReference["conversation"];
        serviceUrl = MicrosoftTeamsServiceUrl.resolve(data.location.serviceUrl);
      } else {
        throw new BadDataException(
          "This chat is not connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and try again.",
        );
      }
    } else {
      const installedTeam: MicrosoftTeamsInstalledTeam | undefined = data
        .location.teamId
        ? this.indexInstalledTeamsByGraphTeamId(miscData.installedTeams)[
            data.location.teamId
          ]
        : undefined;

      conversation = {
        id: `${data.location.channelId};messageid=${data.location.parentMessageId || data.messageId}`,
        isGroup: true,
        conversationType: "channel",
        tenantId: tenantId,
      } as ConversationReference["conversation"];
      serviceUrl = MicrosoftTeamsServiceUrl.resolve(installedTeam?.serviceUrl);
    }

    return {
      bot: {
        id: MicrosoftTeamsAppClientId,
        name: "OneUptime Bot",
      },
      conversation: conversation,
      channelId: "msteams",
      serviceUrl: serviceUrl,
    };
  }

  /*
   * What a person reads of a Microsoft Teams call that failed: OneUptime's
   * own sentence when OneUptime refused it (the app not installed in the
   * team, a shared channel), else Microsoft's refusal in OneUptime's words,
   * with Microsoft's status, code and words after them
   * (MicrosoftTeamsRefusal).
   */
  public static override describeError(error: unknown): string {
    return MicrosoftTeamsRefusal.describe(error);
  }

  /*
   * The Bot Connector answers 404 (NotFound) when the activity is no longer
   * there - somebody deleted the post.
   */
  public static override isMessageGoneError(error: unknown): boolean {
    const statusCode: unknown = (error as { statusCode?: unknown } | null)
      ?.statusCode;

    if (statusCode === 404) {
      return true;
    }

    const code: unknown = (error as { code?: unknown } | null)?.code;

    return code === "NotFound" || code === "ActivityNotFoundInConversation";
  }

  /*
   * True when an error is Microsoft's "bot is not in this conversation"
   * rejection from a proactive Bot Framework send.
   */
  public static isBotNotInConversationRosterError(error: unknown): boolean {
    const message: string = (
      error instanceof Error ? error.message : String(error || "")
    ).toLowerCase();

    if (!message) {
      return false;
    }

    return MICROSOFT_TEAMS_ROSTER_ERROR_FRAGMENTS.some((fragment: string) => {
      return message.includes(fragment);
    });
  }

  /*
   * Actionable replacement for the roster error. Private channels need the app
   * installed into the channel itself; a parent-team install does not cover
   * them, so the two cases get different instructions.
   */
  public static getBotNotInTeamMessage(data: {
    channelName: string;
    membershipType?: string | undefined;
  }): string {
    /*
     * "Not installed" here means no installed app carries THIS deployment's
     * app id — which is also what a OneUptime tile from the Teams store looks
     * like. Saying only "add OneUptime" to an admin who is looking straight at
     * a OneUptime tile reads as nonsense and sends them round the loop again,
     * so name that case explicitly.
     */
    const wrongPackageNote: string = `If a tile named OneUptime is already listed there, it is a different package — the app from the Teams store points at OneUptime Cloud's bot and will never accept posts from this deployment. Remove it, then upload the manifest from Project Settings > Workspace > Microsoft Teams, which is the only package built with this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID.`;

    /*
     * No wrong-package note for private channels. The install check reads
     * /teams/{id}/installedApps — team scope — and a private channel needs its
     * own channel-scope install, so a correct channel install still reads as
     * "not installed" here. Telling that admin their package is the wrong one
     * and to remove it would destroy a working install to fix nothing.
     */
    if (data.membershipType === "private") {
      return `The OneUptime app is not installed in the private channel "${data.channelName}". In Microsoft Teams, open the channel, click the "..." menu, then Manage channel > Apps > Add an app, and add OneUptime. Installing OneUptime in the parent team does not cover private channels.`;
    }

    return `The OneUptime app is not installed in the Microsoft Teams team that owns "${data.channelName}". In Microsoft Teams, click the "..." next to the team name, then Manage team > Apps > More apps, and add OneUptime. Installing OneUptime for yourself or in a chat is not the same as adding it to the team. ${wrongPackageNote}`;
  }

  /*
   * Microsoft rejected the post and we could not confirm why. Everything here
   * is a real cause of that rejection for an app that IS present in the team's
   * app list, which is the case getBotNotInTeamMessage got wrong: the app tile
   * showing up in Manage team > Apps does not mean the bot behind it is the one
   * this deployment authenticates as. Microsoft's own wording is included so
   * the raw error is not lost in the rewrite.
   */
  public static getRosterRejectionMessage(data: {
    channelName: string;
    membershipType?: string | undefined;
    installState: MicrosoftTeamsAppInstallState;
    microsoftError?: unknown;
  }): string {
    const causes: Array<string> = [];

    if (data.membershipType === "private") {
      causes.push(
        `"${data.channelName}" is a private channel, which needs the app installed into the channel itself (channel "..." > Manage channel > Apps > Add an app) — a team-level install does not cover it`,
      );
    } else if (data.installState === MicrosoftTeamsAppInstallState.Installed) {
      /*
       * Graph confirmed a package carrying THIS deployment's app id is in the
       * team, so the usual suspect — a OneUptime package from somewhere else —
       * is largely ruled out and should not lead. "Largely", not "entirely":
       * the check matches teamsApp.externalId, which is the manifest id, and
       * only OneUptime's own generator guarantees that equals the bot id. A
       * hand-edited manifest can satisfy this and still carry a foreign bot, so
       * the wording stays probabilistic rather than promising the admin the
       * package is fine.
       */
      causes.push(
        "the app installed in this team already matches this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID, so the package is probably not the problem — the most likely remaining cause is the Azure Bot resource, below",
      );
    } else {
      causes.push(
        'the OneUptime app has not been added to this team (team "..." > Manage team > Apps > More apps), or the app that was added is a different package whose bot id is not this deployment\'s MICROSOFT_TEAMS_APP_CLIENT_ID',
      );
    }

    causes.push(
      "the Azure Bot resource for this deployment does not have the Microsoft Teams channel enabled",
    );

    /*
     * The list above is a guess, and it only has to be a guess because Graph
     * would not tell us. Say so, and say what turns it into an answer — this is
     * the single cheapest step an admin reading this can take.
     *
     * The promise is hedged for private channels: the grant unlocks a
     * team-scope read, and for a private channel the deciding fact is the
     * channel-scope install, which that read cannot see. Worth granting anyway,
     * just not worth promising it settles this particular send.
     */
    const suffixHint: string =
      data.installState === MicrosoftTeamsAppInstallState.PermissionDenied
        ? data.membershipType === "private"
          ? ` OneUptime could not narrow this down because Microsoft Graph denied the installed-apps check: granting the ${MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this deployment's app registration restores that check for team-level installs, though a private channel's own install still has to be confirmed in Microsoft Teams.`
          : ` OneUptime could not narrow this down because Microsoft Graph denied the installed-apps check: grant the ${MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this deployment's app registration, re-grant admin consent, and try again to be told which cause it is.`
        : "";

    const microsoftMessage: string =
      data.microsoftError instanceof Error
        ? data.microsoftError.message
        : String(data.microsoftError || "");

    const suffix: string = microsoftMessage
      ? ` Microsoft's response was: "${microsoftMessage}"`
      : "";

    return `Microsoft Teams refused the message to "${data.channelName}" because the OneUptime bot is not a member of that conversation. Likely causes: ${causes.join("; ")}.${suffixHint}${suffix}`;
  }

  /*
   * True when Graph refused a read rather than failing it.
   *
   * 403 only, deliberately. Graph answers a missing application permission with
   * 403 and reserves 401 for a token it would not accept — an expired secret, a
   * cached app token that went stale early (see getValidAccessToken, which
   * falls back to the stored token when a refresh fails). Treating 401 as
   * a permission problem would send an admin off to grant a Graph permission
   * when their credential had simply gone stale, which is the same species of
   * wrong-but-confident answer this whole diagnostic exists to stop producing.
   *
   * The error codes are still matched at any status, so a permission refusal
   * that arrives with an unexpected status is not missed.
   */
  public static isGraphPermissionDeniedResponse(
    response: HTTPErrorResponse,
  ): boolean {
    if (response.statusCode === 403) {
      return true;
    }

    const message: string = (response.message || "").toLowerCase();

    if (!message) {
      return false;
    }

    return [
      "authorization_requestdenied",
      "accessdenied",
      "insufficient privileges",
    ].some((fragment: string) => {
      return message.includes(fragment);
    });
  }

  /*
   * Asks Graph whether this deployment's Teams app is installed in a team.
   *
   * Matching is on teamsApp.externalId, which is the manifest id — and the
   * manifest OneUptime generates sets both that and the bot id to
   * MICROSOFT_TEAMS_APP_CLIENT_ID. So this answers the question that actually
   * matters ("is the app THIS deployment authenticates as installed here?"),
   * not the weaker one an admin can answer by eye ("is something called
   * OneUptime in the app list?").
   *
   * No failure is ever reported as NotInstalled. The call needs
   * TeamsAppInstallation.ReadForTeam.All, which deployments connected before it
   * was documented have not granted, and a missing permission must not be
   * reported as a missing install. A refusal comes back as PermissionDenied so
   * the admin is told which grant to add; everything else is Unknown.
   */
  @CaptureSpan()
  public static async isAppInstalledInTeam(data: {
    authToken: string;
    projectId: ObjectID;
    teamId: string;
  }): Promise<MicrosoftTeamsAppInstallState> {
    if (!MicrosoftTeamsAppClientId) {
      return MicrosoftTeamsAppInstallState.Unknown;
    }

    try {
      const accessToken: string = await this.getValidAccessToken({
        authToken: data.authToken,
        projectId: data.projectId,
      });

      let nextLink: string | null = MicrosoftTeamsHosts.getGraphUrl(
        `/teams/${data.teamId}/installedApps?$expand=teamsApp`,
      );
      let pageCount: number = 0;

      while (nextLink) {
        pageCount++;

        if (pageCount > MICROSOFT_TEAMS_MAX_PAGES) {
          logger.warn(
            `Stopped paginating installed apps for team ${data.teamId} after ${MICROSOFT_TEAMS_MAX_PAGES} pages.`,
          );
          return MicrosoftTeamsAppInstallState.Unknown;
        }

        const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.get({
            url: URL.fromString(nextLink),
            headers: {
              Authorization: `Bearer ${accessToken}`,
              "Content-Type": "application/json",
            },
          });

        if (response instanceof HTTPErrorResponse) {
          /*
           * A refusal is not a failure. That distinction is the whole value of
           * this call: it is the difference between "we cannot tell you which of
           * four causes this is" and "grant this one permission and we will tell
           * you".
           */
          if (this.isGraphPermissionDeniedResponse(response)) {
            logger.warn(
              `Cannot read installed apps for team ${data.teamId}: Microsoft Graph denied the request. Grant the ${MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this app registration and re-grant admin consent so OneUptime can verify Teams app installs.`,
            );
            return MicrosoftTeamsAppInstallState.PermissionDenied;
          }

          logger.debug(
            `Could not read installed apps for team ${data.teamId}; treating installation as unknown.`,
          );
          logger.debug(response);
          return MicrosoftTeamsAppInstallState.Unknown;
        }

        const installedApps: Array<JSONObject> =
          (response.data["value"] as Array<JSONObject>) || [];

        for (const installedApp of installedApps) {
          const teamsApp: JSONObject =
            (installedApp["teamsApp"] as JSONObject) || {};

          if (teamsApp["externalId"] === MicrosoftTeamsAppClientId) {
            return MicrosoftTeamsAppInstallState.Installed;
          }
        }

        nextLink = MicrosoftTeamsHosts.readGraphNextLink(response.data);

        /*
         * A next page that is not on this cloud's Graph is not followed - the
         * request would carry the app's Graph token - so the pages not read
         * might hold the app: say it is not known, not that it is missing.
         */
        if (!nextLink && response.data["@odata.nextLink"]) {
          logger.warn(
            `Microsoft Graph answered the installed apps of team ${data.teamId} with a next page that is not on Microsoft Graph; it was not followed.`,
          );
          return MicrosoftTeamsAppInstallState.Unknown;
        }
      }

      return MicrosoftTeamsAppInstallState.NotInstalled;
    } catch (err) {
      logger.debug(
        `Error checking whether the OneUptime app is installed in team ${data.teamId}; treating installation as unknown.`,
      );
      logger.debug(err);
      return MicrosoftTeamsAppInstallState.Unknown;
    }
  }

  /*
   * Sends an adaptive card to a Teams group chat or personal (1:1) chat via a
   * proactive Bot Framework message. The OneUptime app must have been added to
   * the chat — Graph has no app-only permission for posting to chats, so the
   * bot conversation is the only supported transport.
   */
  @CaptureSpan()
  public static async sendAdaptiveCardToChat(data: {
    chatId: string;
    projectId: ObjectID;
    adaptiveCard: JSONObject;
    // What a notification shows of the card (sendAdaptiveCardToChannel).
    summary?: string | undefined;
  }): Promise<WorkspaceThread> {
    logger.debug("sendAdaptiveCardToChat called with data:");
    logger.debug(`Chat ID: ${data.chatId}`);
    logger.debug(`Project ID: ${data.projectId.toString()}`);

    try {
      const projectAuth: WorkspaceProjectAuthToken | null =
        await WorkspaceProjectAuthTokenService.getProjectAuth({
          projectId: data.projectId,
          workspaceType: WorkspaceType.MicrosoftTeams,
        });

      if (!projectAuth || !projectAuth.miscData) {
        throw new BadDataException(
          "Microsoft Teams integration not found for this project",
        );
      }

      const miscData: MicrosoftTeamsMiscData =
        projectAuth.miscData as MicrosoftTeamsMiscData;
      if (!miscData.botId) {
        throw new BadDataException(
          "Bot ID not found in Microsoft Teams integration",
        );
      }

      const tenantId: string | undefined = projectAuth.workspaceProjectId;

      if (!tenantId) {
        throw new BadDataException(
          "Tenant ID not found in Microsoft Teams integration",
        );
      }

      if (!MicrosoftTeamsAppClientId) {
        throw new BadDataException(
          "Microsoft Teams App Client ID not configured",
        );
      }

      const chat: MicrosoftTeamsChat | undefined =
        miscData.availableChats?.[data.chatId];

      if (!chat) {
        throw new BadDataException(
          "This chat is not connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and try again.",
        );
      }

      const adapter: CloudAdapter = this.getBotAdapter();

      const conversationReference: ConversationReference = {
        bot: {
          id: MicrosoftTeamsAppClientId,
          name: "OneUptime Bot",
        },
        conversation: {
          id: chat.id,
          name: chat.name,
          isGroup: chat.chatType === "groupChat",
          conversationType: chat.chatType,
          tenantId: tenantId,
        },
        channelId: "msteams",
        /*
         * Fallback is the commercial-cloud global endpoint; the serviceUrl
         * captured from bot activities is preferred (required for GCC/DoD).
         * A stored URL that is not a Microsoft host is refused.
         */
        serviceUrl: MicrosoftTeamsServiceUrl.resolve(chat.serviceUrl),
      };

      logger.debug(
        `Chat conversation reference: ${JSON.stringify(conversationReference)}`,
      );

      let messageId: string = "";

      await adapter.continueConversationAsync(
        MicrosoftTeamsAppClientId,
        conversationReference,
        async (context: TurnContext) => {
          logger.debug("Sending adaptive card to chat as proactive message");

          const message: Partial<Activity> = MessageFactory.attachment({
            contentType: "application/vnd.microsoft.card.adaptive",
            content: data.adaptiveCard,
          });

          if (data.summary) {
            message.summary = data.summary;
          }

          const response: ResourceResponse | undefined =
            await context.sendActivity(message);

          messageId = response?.id || "";

          logger.debug(`Chat message sent with ID: ${messageId}`);
        },
      );

      const thread: WorkspaceThread = {
        channel: {
          id: chat.id,
          name: chat.name,
          workspaceType: WorkspaceType.MicrosoftTeams,
        },
        threadId: messageId,
      };

      logger.debug(
        `Sent message to chat via Bot Framework: ${JSON.stringify(thread)}`,
      );
      return thread;
    } catch (error) {
      logger.error("Error sending adaptive card to chat via Bot Framework:", {
        projectId: data.projectId.toString(),
        chatId: data.chatId,
      });
      logger.error(error);
      throw error;
    }
  }

  @CaptureSpan()
  public static override async getWorkspaceChannelFromChannelId(data: {
    authToken: string;
    channelId: string;
    teamId: string;
    projectId: ObjectID;
  }): Promise<WorkspaceChannel> {
    logger.debug("=== getWorkspaceChannelFromChannelId called ===", {
      projectId: data.projectId?.toString(),
      channelId: data.channelId,
      teamId: data.teamId,
    });

    if (!data.projectId) {
      throw new BadDataException(
        "projectId is required to get Microsoft Teams channel by ID",
      );
    }

    if (!data.teamId) {
      throw new BadDataException(
        "teamId is required to get Microsoft Teams channel by ID",
      );
    }

    if (!data.channelId) {
      throw new BadDataException(
        "channelId is required to get Microsoft Teams channel by ID",
      );
    }

    logger.debug(`Channel ID: ${data.channelId}`);
    logger.debug(`Team ID: ${data.teamId}`);
    logger.debug(`Project ID: ${data.projectId.toString()}`);

    try {
      // Get valid access token
      const accessToken: string | null = await this.getValidAccessToken({
        authToken: data.authToken,
        projectId: data.projectId,
      });

      logger.debug("Access token obtained for channel info retrieval");

      // Fetch channel information from Microsoft Graph API
      const apiUrl: string = MicrosoftTeamsHosts.getGraphUrl(
        `/teams/${data.teamId}/channels/${data.channelId}`,
      );
      logger.debug(`Making API call to: ${apiUrl}`);

      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get({
          url: URL.fromString(apiUrl),
          headers: {
            Authorization: `Bearer ${accessToken}`,
            "Content-Type": "application/json",
          },
        });

      if (response instanceof HTTPErrorResponse) {
        logger.error("Error getting channel info from Microsoft Graph API:", {
          projectId: data.projectId.toString(),
          channelId: data.channelId,
          teamId: data.teamId,
        });
        logger.error(response);
        // Fall back to basic channel object
        logger.debug("Falling back to basic channel object");
        return {
          id: data.channelId,
          name: data.channelId,
          workspaceType: WorkspaceType.MicrosoftTeams,
          teamId: data.teamId,
        };
      }

      logger.debug("Channel info API call successful");
      const channelData: JSONObject = response.data;

      const channel: WorkspaceChannel = {
        id: data.channelId,
        name: channelData["displayName"] as string,
        workspaceType: WorkspaceType.MicrosoftTeams,
        teamId: data.teamId,
        membershipType: channelData["membershipType"] as string | undefined,
      };

      logger.debug(`Channel info retrieved: ${JSON.stringify(channel)}`);
      return channel;
    } catch (error) {
      logger.error("Error fetching channel information:", {
        projectId: data.projectId.toString(),
        channelId: data.channelId,
        teamId: data.teamId,
      });
      logger.error(error);
      throw error;
    }
  }

  /*
   * A card drawn from message blocks - the same blocks Slack draws a
   * message from: Markdown, headers, dividers and buttons.
   */
  public static buildAdaptiveCardFromMessageBlocks(data: {
    messageBlocks: Array<WorkspaceMessageBlock>;
    /*
     * Whether the card shows the message's inline images
     * (MicrosoftTeamsInlineImages). Without, or past what a card carries,
     * each is its alt text.
     */
    showInlineImages?: boolean | undefined;
  }): JSONObject {
    logger.debug("=== buildAdaptiveCardFromMessageBlocks called ===");
    logger.debug(`Number of message blocks: ${data.messageBlocks.length}`);

    const card: JSONObject = {
      type: "AdaptiveCard",
      $schema: "http://adaptivecards.io/schemas/adaptive-card.json",
      version: "1.5",
      body: [],
      actions: [],
    };

    const body: Array<JSONObject> = [];
    const actions: Array<JSONObject> = [];
    let imageCount: number = 0;
    let imageBytes: number = 0;
    // A menu's dropdown is on the card: the card's own buttons leave it out.
    let hasMenuInput: boolean = false;
    // The people the card's text mentions on purpose (issue #7968).
    const mentions: Array<WorkspacePayloadMention> = [];

    for (const block of data.messageBlocks) {
      logger.debug(`Processing message block of type: ${block._type}`);

      if (block._type === "WorkspacePayloadInlineImage") {
        const inlineImage: WorkspacePayloadInlineImage =
          block as WorkspacePayloadInlineImage;

        if (
          data.showInlineImages &&
          MicrosoftTeamsInlineImages.isShownByTeams(inlineImage.image) &&
          imageCount < MicrosoftTeamsInlineImages.MAX_IMAGES_PER_CARD &&
          imageBytes + inlineImage.image.byteLength <=
            MicrosoftTeamsInlineImages.MAX_IMAGE_BYTES_PER_CARD
        ) {
          imageCount++;
          imageBytes += inlineImage.image.byteLength;
          body.push(MicrosoftTeamsInlineImages.getImageElement(inlineImage));
        } else if (inlineImage.fallbackMarkdown) {
          body.push(
            this.getMarkdownBlock({
              payloadMarkdownBlock: {
                _type: "WorkspacePayloadMarkdown",
                text: inlineImage.fallbackMarkdown,
              },
            }),
          );
        }

        continue;
      }

      if (block._type === "WorkspacePayloadMarkdown") {
        const markdownBlock: WorkspacePayloadMarkdown =
          block as WorkspacePayloadMarkdown;
        logger.debug(`Markdown text: ${markdownBlock.text}`);
        const markdownObj: JSONObject = this.getMarkdownBlock({
          payloadMarkdownBlock: markdownBlock,
        });
        body.push(markdownObj);
        mentions.push(...(markdownBlock.mentions || []));

        // Its menu, under it (getMenuElements).
        if (markdownBlock.menu) {
          const menuElements: Array<JSONObject> = this.getMenuElements(
            markdownBlock.menu,
          );

          body.push(...menuElements);
          // More than one option: a dropdown to choose from.
          hasMenuInput =
            hasMenuInput || this.getMenuOptions(markdownBlock.menu).length > 1;
        }
      } else if (block._type === "WorkspacePayloadContext") {
        body.push(
          this.getContextBlock({
            payloadContextBlock: block as WorkspacePayloadContext,
          }),
        );
      } else if (block._type === "WorkspacePayloadHeader") {
        const headerBlock: WorkspacePayloadHeader =
          block as WorkspacePayloadHeader;
        logger.debug(`Header text: ${headerBlock.text}`);
        const headerObj: JSONObject = this.getHeaderBlock({
          payloadHeaderBlock: headerBlock,
        });
        body.push(headerObj);
      } else if (block._type === "WorkspacePayloadButtons") {
        const buttonsBlock: WorkspacePayloadButtons =
          block as WorkspacePayloadButtons;
        logger.debug(`Processing ${buttonsBlock.buttons.length} buttons`);
        for (const button of buttonsBlock.buttons) {
          logger.debug(
            `Button: ${button.title} -> ${button.url ? button.url.toString() : "invoke"}`,
          );
          const actionObj: JSONObject = this.getButtonBlock({
            payloadButtonBlock: button,
          });
          actions.push(actionObj);
        }

        /*
         * The actions fewer people need go in the card's overflow menu
         * (…): Teams draws an action of mode "secondary" there, after the
         * buttons. A client that knows no overflow menu draws it as one
         * more button.
         */
        for (const button of buttonsBlock.menuButtons || []) {
          actions.push({
            ...this.getButtonBlock({
              payloadButtonBlock: button,
            }),
            mode: "secondary",
          });
        }
      }
    }

    /*
     * A card with a menu's dropdown: its own buttons - the Home's Declare
     * incident, Refresh - neither check the dropdown nor send what it holds
     * (associatedInputs none). Only the menu's button does.
     */
    if (hasMenuInput) {
      for (const action of actions) {
        if (action["type"] === "Action.Submit") {
          action["associatedInputs"] = "none";
        }
      }
    }

    card["body"] = body;
    card["actions"] = actions;

    /*
     * Teams notifies the person of each <at> tag the text holds only with
     * a mention entity for it (WorkspaceMentions).
     */
    if (mentions.length > 0) {
      const entities: Array<JSONObject> =
        WorkspaceMentions.getMicrosoftTeamsEntities({
          texts: body
            .filter((element: JSONObject): boolean => {
              return typeof element["text"] === "string";
            })
            .map((element: JSONObject): string => {
              return element["text"] as string;
            }),
          mentions: mentions,
        });

      if (entities.length > 0) {
        card["msteams"] = { entities: entities };
      }
    }

    logger.debug(
      `Built adaptive card with ${body.length} body elements and ${actions.length} actions`,
    );

    /*
     * Each text block fits on its own (getMarkdownBlock), but a card
     * carries many: the card is measured as it is sent, and one over what
     * Teams takes has its longest text blocks cut to fit (fitAdaptiveCard).
     */
    return MicrosoftTeamsMessageSize.fitAdaptiveCard(card);
  }

  /*
   * A line's menu (WorkspacePayloadMenu), as a card draws it under the line:
   * a card's dropdown cannot act by itself, so a button sends the option
   * chosen -
   *
   *   [ Switch project         ▾ ] [ Switch ]
   *
   * - checked first, so a press with nothing chosen says what to do instead
   * of sending nothing. A menu of one option is one button that names it,
   * "Switch to Acme Staging": nothing to choose. Each option is cut to what a
   * button shows, and at most MAX_CARD_MENU_OPTIONS are listed; a menu with
   * no option to list draws nothing, and the line stands on its own.
   */
  public static getMenuElements(menu: WorkspacePayloadMenu): Array<JSONObject> {
    const options: Array<WorkspacePayloadMenuOption> =
      this.getMenuOptions(menu);

    if (options.length === 0) {
      return [];
    }

    const submitTitle: string = menu.submitTitle || menu.placeholder;

    if (options.length === 1) {
      return [
        {
          type: "ActionSet",
          spacing: "Small",
          actions: [
            {
              type: "Action.Submit",
              title: `${submitTitle} to ${this.getMenuOptionText(options[0]!.label)}`,
              data: {
                action: menu.actionId,
                actionValue: options[0]!.value,
              },
            },
          ],
        },
      ];
    }

    const dropdown: JSONObject = {
      type: "Input.ChoiceSet",
      id: MICROSOFT_TEAMS_MENU_INPUT_ID,
      style: "compact",
      placeholder: menu.placeholder,
      isRequired: true,
      choices: options.map((option: WorkspacePayloadMenuOption): JSONObject => {
        return {
          title: this.getMenuOptionText(option.label),
          value: option.value,
        };
      }),
    };

    if (menu.requiredMessage) {
      dropdown["errorMessage"] = menu.requiredMessage;
    }

    return [
      {
        type: "ColumnSet",
        spacing: "Small",
        columns: [
          {
            type: "Column",
            width: "stretch",
            verticalContentAlignment: "Center",
            items: [dropdown],
          },
          {
            type: "Column",
            width: "auto",
            verticalContentAlignment: "Center",
            items: [
              {
                type: "ActionSet",
                actions: [
                  {
                    type: "Action.Submit",
                    title: submitTitle,
                    data: {
                      action: menu.actionId,
                    },
                  },
                ],
              },
            ],
          },
        ],
      },
    ];
  }

  /*
   * The options a card's menu lists: those with text to show and a value
   * to send, at most MAX_CARD_MENU_OPTIONS - none for a menu with no action.
   */
  private static getMenuOptions(
    menu: WorkspacePayloadMenu,
  ): Array<WorkspacePayloadMenuOption> {
    if (!menu.actionId) {
      return [];
    }

    return menu.options
      .filter((option: WorkspacePayloadMenuOption): boolean => {
        return Boolean(option.label.trim()) && Boolean(option.value);
      })
      .slice(0, MAX_CARD_MENU_OPTIONS);
  }

  // An option's text as a card's menu shows it: one line, cut with "…".
  private static getMenuOptionText(label: string): string {
    const text: string = label.replace(CARD_MENU_WHITESPACE, " ").trim();

    return text.length > CARD_MENU_OPTION_MAX_LENGTH
      ? `${cutToLength(text, CARD_MENU_OPTION_MAX_LENGTH - 1).trimEnd()}…`
      : text;
  }

  private static convertAdaptiveCardToHtml(adaptiveCard: JSONObject): string {
    logger.debug("=== convertAdaptiveCardToHtml called ===");

    // Convert adaptive card to basic HTML for fallback
    let html: string = "";
    const body: Array<JSONObject> =
      (adaptiveCard["body"] as Array<JSONObject>) || [];

    logger.debug(`Converting ${body.length} body elements to HTML`);

    for (const element of body) {
      if (element["type"] === "TextBlock") {
        const text: string = element["text"] as string;
        const size: string = element["size"] as string;

        if (size === "Large") {
          html += `<h2>${text}</h2>`;
          logger.debug(`Added header: ${text}`);
        } else {
          html += `<p>${text}</p>`;
          logger.debug(`Added paragraph: ${text}`);
        }
      }
    }

    const actions: Array<JSONObject> =
      (adaptiveCard["actions"] as Array<JSONObject>) || [];
    if (actions.length > 0) {
      logger.debug(`Converting ${actions.length} actions to HTML`);
      html += "<div>";
      for (const action of actions) {
        if (action["type"] === "Action.OpenUrl") {
          const title: string = action["title"] as string;
          const url: string = action["url"] as string;
          html += `<a href="${url}">${title}</a> `;
          logger.debug(`Added link: ${title} -> ${url}`);
        }
      }
      html += "</div>";
    }

    logger.debug(`Generated HTML length: ${html.length} characters`);
    return html;
  }

  // Placeholder implementations for abstract methods
  @CaptureSpan()
  public static override async showModalToUser(_data: {
    authToken: string;
    triggerId: string;
    modalBlock: WorkspaceModalBlock;
  }): Promise<void> {
    // Microsoft Teams doesn't support modals in the same way as Slack
    throw new Error("Modals are not supported in Microsoft Teams integration");
  }

  @CaptureSpan()
  public static override async archiveChannels(_data: {
    userId: string;
    channelIds: Array<string>;
    authToken: string;
    sendMessageBeforeArchiving: WorkspacePayloadMarkdown;
    projectId: ObjectID;
  }): Promise<void> {
    // Microsoft Teams doesn't support archiving channels via API
    throw new Error(
      "Channel archiving is not supported in Microsoft Teams integration",
    );
  }

  @CaptureSpan()
  public static override async joinChannel(_data: {
    authToken: string;
    channelId: string;
  }): Promise<void> {
    // Bot automatically has access to channels in Teams
    logger.debug("Bot automatically has access to Teams channels");
  }

  @CaptureSpan()
  public static override async inviteUserToChannelByChannelId(_data: {
    authToken: string;
    channelId: string;
    workspaceUserId: string;
  }): Promise<void> {
    // Teams channel membership is managed differently
    logger.debug("Teams channel membership is managed at the team level");
  }

  @CaptureSpan()
  public static override async inviteUserToChannelByChannelName(_data: {
    authToken: string;
    channelName: string;
    workspaceUserId: string;
    projectId: ObjectID;
  }): Promise<void> {
    // Teams channel membership is managed differently
    logger.debug("Teams channel membership is managed at the team level");
  }

  @CaptureSpan()
  public static override async getAllWorkspaceChannels(data: {
    authToken: string;
    projectId: ObjectID;
    teamId: string;
  }): Promise<Dictionary<WorkspaceChannel>> {
    logger.debug("Getting all workspace channels for team ID: " + data.teamId);

    // Get valid access token
    const accessToken: string | null = await this.getValidAccessToken({
      authToken: data.authToken,
      projectId: data.projectId,
    });

    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.get({
        url: URL.fromString(
          MicrosoftTeamsHosts.getGraphUrl(`/teams/${data.teamId}/channels`),
        ),
        headers: {
          Authorization: `Bearer ${accessToken}`,
          "Content-Type": "application/json",
        },
      });

    if (response instanceof HTTPErrorResponse) {
      logger.error("Error response from Microsoft Graph API:");
      logger.error(response);
      throw response;
    }

    const channelsData: JSONObject = response.data;
    const channelsArray: Array<JSONObject> =
      (channelsData["value"] as Array<JSONObject>) || [];

    const channelsDict: Dictionary<WorkspaceChannel> = {};

    for (const channelData of channelsArray) {
      const membershipType: string | undefined = channelData[
        "membershipType"
      ] as string | undefined;

      /*
       * Microsoft Teams does not support bots in shared channels, so offering
       * one as a notification destination can only ever produce a failed send.
       */
      if (membershipType === "shared") {
        logger.debug(
          `Skipping shared channel ${channelData["displayName"]} — Teams does not support bots in shared channels.`,
        );
        continue;
      }

      const channel: WorkspaceChannel = {
        id: channelData["id"] as string,
        name: channelData["displayName"] as string,
        workspaceType: WorkspaceType.MicrosoftTeams,
        teamId: data.teamId,
        membershipType: membershipType,
      };
      channelsDict[channel.id] = channel;
    }

    logger.debug(
      `Retrieved ${Object.keys(channelsDict).length} channels from API`,
    );
    return channelsDict;
  }

  @CaptureSpan()
  public static override async doesChannelExist(data: {
    authToken: string;
    channelName: string;
    projectId: ObjectID;
    teamId?: string;
  }): Promise<boolean> {
    if (!data.teamId) {
      throw new BadDataException(
        "teamId is required for Microsoft Teams doesChannelExist",
      );
    }
    const channel: WorkspaceChannel | null =
      await this.getWorkspaceChannelByName({
        authToken: data.authToken,
        channelName: data.channelName,
        projectId: data.projectId,
        teamId: data.teamId,
      });
    return channel !== null;
  }

  @CaptureSpan()
  public static override async isUserInChannel(_data: {
    authToken: string;
    channelId: string;
    userId: string;
  }): Promise<boolean> {
    return false; // Placeholder
  }

  // Block generation methods - these create adaptive card elements
  @CaptureSpan()
  public static override getDividerBlock(): JSONObject {
    return {
      type: "Container",
      separator: true,
      items: [],
    };
  }

  @CaptureSpan()
  public static override getButtonsBlock(_data: {
    payloadButtonsBlock: WorkspacePayloadButtons;
  }): JSONObject {
    // Return adaptive card actions
    return {
      type: "ActionSet",
      actions: [],
    };
  }

  /*
   * Small, muted text under a card's content (WorkspacePayloadContext): a
   * subtle small text block, a little apart from what is above it.
   */
  @CaptureSpan()
  public static override getContextBlock(data: {
    payloadContextBlock: WorkspacePayloadContext;
  }): JSONObject {
    return {
      ...this.getMarkdownBlock({
        payloadMarkdownBlock: {
          _type: "WorkspacePayloadMarkdown",
          text: data.payloadContextBlock.text,
        },
      }),
      isSubtle: true,
      size: "Small",
      spacing: "Medium",
    };
  }

  @CaptureSpan()
  public static override getHeaderBlock(data: {
    payloadHeaderBlock: WorkspacePayloadHeader;
  }): JSONObject {
    return {
      type: "TextBlock",
      text: data.payloadHeaderBlock.text,
      size: "Large",
      weight: "Bolder",
    };
  }

  /*
   * A text block. An image whose address is a data: URL - a screenshot in a
   * description - is its alt text here: sendMessage shows it as an image of
   * its own before a markdown block gets here (WorkspaceInlineImages). A
   * text more than a message can carry, measured as it is sent, is cut,
   * with a note (fitMarkdownText).
   */
  @CaptureSpan()
  public static override getMarkdownBlock(data: {
    payloadMarkdownBlock: WorkspacePayloadMarkdown;
  }): JSONObject {
    return {
      type: "TextBlock",
      text: MicrosoftTeamsMessageSize.fitMarkdownText(
        ChatInlineImages.toText(data.payloadMarkdownBlock.text),
      ),
      wrap: true,
      markdown: true,
    };
  }

  @CaptureSpan()
  public static override getButtonBlock(data: {
    payloadButtonBlock: WorkspaceMessagePayloadButton;
  }): JSONObject {
    // If URL is present, render as link; otherwise use Action.Submit to post back action/value
    if (data.payloadButtonBlock.url) {
      const openUrl: JSONObject = {
        type: "Action.OpenUrl",
        title: data.payloadButtonBlock.title,
        url: data.payloadButtonBlock.url.toString(),
      };

      if (data.payloadButtonBlock.isPrimary) {
        openUrl["style"] = "positive";
      }

      return openUrl;
    }

    const submit: JSONObject = {
      type: "Action.Submit",
      title: data.payloadButtonBlock.title,
      data: {
        action: data.payloadButtonBlock.actionId,
        actionValue: data.payloadButtonBlock.value,
      },
    };

    // The one button the card asks for: Teams draws it as its positive action.
    if (data.payloadButtonBlock.isPrimary) {
      submit["style"] = "positive";
    }

    return submit;
  }

  // Other block methods - placeholders for now
  @CaptureSpan()
  public static override getCheckboxBlock(_data: {
    payloadCheckboxBlock: WorkspaceCheckboxBlock;
  }): JSONObject {
    return { type: "Input.Toggle" };
  }

  @CaptureSpan()
  public static override getDateTimePickerBlock(_data: {
    payloadDateTimePickerBlock: WorkspaceDateTimePickerBlock;
  }): JSONObject {
    return { type: "Input.Date" };
  }

  @CaptureSpan()
  public static override getTextAreaBlock(_data: {
    payloadTextAreaBlock: WorkspaceTextAreaBlock;
  }): JSONObject {
    return { type: "Input.Text", isMultiline: true };
  }

  @CaptureSpan()
  public static override getTextBoxBlock(_data: {
    payloadTextBoxBlock: WorkspaceTextBoxBlock;
  }): JSONObject {
    return { type: "Input.Text" };
  }

  @CaptureSpan()
  public static override getImageBlock(_data: {
    payloadImageBlock: WorkspacePayloadImage;
  }): JSONObject {
    return { type: "Image" };
  }

  @CaptureSpan()
  public static override getDropdownBlock(_data: {
    payloadDropdownBlock: WorkspaceDropdownBlock;
  }): JSONObject {
    return { type: "Input.ChoiceSet" };
  }

  @CaptureSpan()
  public static override getModalBlock(_data: {
    payloadModalBlock: WorkspaceModalBlock;
  }): JSONObject {
    // Teams doesn't support modals like Slack
    return {};
  }

  @CaptureSpan()
  public static override async sendPayloadBlocksToChannel(_data: {
    authToken: string;
    workspaceChannel: WorkspaceChannel;
    blocks: Array<JSONObject>;
  }): Promise<WorkspaceThread> {
    // This is handled by sendAdaptiveCardToChannel
    throw new Error("Use sendAdaptiveCardToChannel instead");
  }

  @CaptureSpan()
  public static convertMarkdownToTeamsRichText(markdown: string): string {
    // Basic markdown to Teams format conversion
    return markdown
      .replace(/\*\*(.*?)\*\*/g, "<strong>$1</strong>")
      .replace(/\*(.*?)\*/g, "<em>$1</em>")
      .replace(/`(.*?)`/g, "<code>$1</code>");
  }

  // Bot Framework specific methods
  @CaptureSpan()
  public static async handleBotMessageActivity(data: {
    activity: JSONObject;
    turnContext: TurnContext;
  }): Promise<void> {
    // Handle direct messages to bot or @mentions via Bot Framework
    const messageText: string = (data.activity["text"] as string) || "";
    const possibleActionValue: JSONObject =
      (data.activity["value"] as JSONObject) || {};
    const from: JSONObject = (data.activity["from"] as JSONObject) || {};
    const conversation: JSONObject =
      (data.activity["conversation"] as JSONObject) || {};
    const channelData: JSONObject =
      (data.activity["channelData"] as JSONObject) || {};
    const entities: Array<JSONObject> =
      (data.activity["entities"] as Array<JSONObject>) || [];

    logger.debug(`Bot message from: ${JSON.stringify(from)}`);
    logger.debug(`Message text: ${messageText}`);
    logger.debug(`Conversation: ${JSON.stringify(conversation)}`);
    logger.debug(`Channel data: ${JSON.stringify(channelData)}`);
    logger.debug(`Entities: ${JSON.stringify(entities)}`);

    /*
     * Loop-guard: never process the bot's own messages. Teams generally does not
     * echo the bot to itself, but if the sender is the bot recipient (same id) or
     * is flagged with the "bot" role, ignore the activity to avoid a self-reply
     * loop when routing free-form text to the AI assistant.
     */
    const senderId: string = (from["id"] as string) || "";
    const botRecipientId: string = (data.activity["recipient"] as JSONObject)?.[
      "id"
    ] as string;
    const senderRole: string = (from["role"] as string) || "";
    if (
      senderRole === "bot" ||
      (senderId && botRecipientId && senderId === botRecipientId)
    ) {
      logger.debug(
        "Message activity originates from the bot itself; ignoring to prevent a loop",
      );
      return;
    }

    /*
     * Backfill chat capture from inbound messages. Chats where the app was
     * installed before chat capture shipped never fire install events — per
     * Microsoft docs, app upgrades only send installationUpdate when the
     * manifest's bot is added or removed, so a version bump alone re-fires
     * nothing. Messaging the bot in a chat is the documented recovery path,
     * and this also keeps the stored serviceUrl fresh (docs: verify the
     * stored serviceUrl when a new message arrives). Cheap when the chat is
     * already captured (single read, no roster fetch, no write).
     */
    const messageConversationType: string =
      (conversation["conversationType"] as string) || "";
    if (
      messageConversationType === "personal" ||
      messageConversationType === "groupChat"
    ) {
      await this.captureChatFromBotActivity({
        activity: data.activity,
        turnContext: data.turnContext,
        onlyIfMissingOrStale: true,
      });
    }

    /*
     * Same backfill for team installs. Teams the app was added to before we
     * started recording installs fire no new install event, so an @mention in
     * any channel of that team is the recovery path that makes proactive
     * channel notifications work again.
     */
    if (messageConversationType === "channel") {
      await this.captureTeamFromBotActivity({
        activity: data.activity,
        turnContext: data.turnContext,
        onlyIfMissingOrStale: true,
      });
    }

    // Check if the bot was mentioned
    const recipientId: string = (data.activity["recipient"] as JSONObject)?.[
      "id"
    ] as string;
    const conversationType: string =
      (conversation["conversationType"] as string) || "";
    const isDirectMessage: boolean = conversationType === "personal";
    const isMentioned: boolean = entities.some((entity: JSONObject) => {
      return (
        entity["type"] === "mention" &&
        (entity["mentioned"] as JSONObject)?.["id"] === recipientId
      );
    });

    // An Adaptive Card submit arrives as a message whose value names the action.
    const isCardSubmit: boolean = Boolean(
      (possibleActionValue["action"] as string) ||
        (possibleActionValue["data"] as any)?.["action"],
    );

    /*
     * Only respond to card submits, direct messages and @mentions. Teams
     * delivers the bot every message of the channels and group chats it is
     * in (the app's ChannelMessage.Read.Group and ChatMessage.Read.Chat), so
     * people talking to each other - under a notification card included -
     * get no answer from it (#4768).
     */
    if (!isCardSubmit && !isDirectMessage && !isMentioned) {
      logger.debug("Bot not mentioned in channel message, ignoring");
      return;
    }

    /*
     * Teams delivers an activity again when the first delivery was slow or
     * failed. Handling it twice sends every reply twice and creates a
     * submitted incident twice, so only the first delivery is handled.
     */
    if (!(await MicrosoftTeamsActivityDeduplicator.claim(data.activity))) {
      logger.debug(
        "Microsoft Teams delivered this activity before; ignoring the repeat",
        {
          activityId: (data.activity["id"] as string) || "",
        },
      );
      return;
    }

    // If this is actually an Adaptive Card submit wrapped as a message, route to invoke handler
    if (isCardSubmit) {
      logger.debug(
        "Message activity contains action payload; routing to invoke handler",
      );
      await this.handleBotInvokeActivity({
        activity: data.activity,
        turnContext: data.turnContext,
      });
      return;
    }

    await this.answerTypedMessage({
      activity: data.activity,
      turnContext: data.turnContext,
    });
  }

  /*
   * A message typed to the bot - a command, or a question for OneUptime AI -
   * answered in its project, told apart by what it carries
   * (resolveProjectByTenantId). In an organization connected to several
   * projects, one that nothing ties to one of them asks its sender which,
   * with a button for each (MicrosoftTeamsProjectChoice), and is made again
   * here, in `chosenProjectId`, once they choose - or, when that cannot be
   * asked, is answered with the projects and where to try again. A question
   * in a conversation whose project its sender chose for an earlier one is
   * answered there.
   */
  @CaptureSpan()
  public static async answerTypedMessage(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    chosenProjectId?: ObjectID | undefined;
  }): Promise<void> {
    const messageText: string = (data.activity["text"] as string) || "";
    const channelData: JSONObject =
      (data.activity["channelData"] as JSONObject) || {};

    /*
     * Preserve the original casing of the user's question. The AI assistant
     * should receive the free-form text exactly as the user typed it (case,
     * punctuation and spacing all matter), with only the @mentions stripped
     * - read in one walk, however long the message (MicrosoftTeamsMentionText).
     */
    const originalQuestionText: string =
      MicrosoftTeamsMentionText.removeMentions(messageText).trim();

    // The same text in lower case, for the commands Teams matches exactly.
    const cleanText: string = originalQuestionText.toLowerCase();

    /*
     * Teams' own lists ("show active incidents") are matched exactly, so a
     * question that only starts with their words - "show active incidents
     * in eu-west-1" - goes to the AI assistant. Everything else is read as
     * Slack reads the text after /oneuptime (WorkspaceCommands): incident,
     * maintenance, oncall, ask or help - or a question. Explicit commands
     * are matched precisely, so natural-language questions that merely
     * contain a command's word ("help me find slow queries") fall through
     * to the AI assistant.
     */
    const listCommand: MicrosoftTeamsListCommand | null =
      MicrosoftTeamsCommands.getListCommand(cleanText);

    const input: WorkspaceCommandInput =
      WorkspaceCommands.parse(originalQuestionText);

    /*
     * The command, named for log lines that must not quote the message: a
     * free-form question can carry things that do not belong in a log.
     */
    const commandName: string | undefined =
      listCommand ||
      input.command ||
      (input.misspelt ? `misspelt ${input.misspelt.command}` : undefined);

    let projectId: ObjectID | undefined = undefined;

    try {
      // Extract tenant ID to get project ID
      const tenantId: string = (channelData["tenant"] as JSONObject)?.[
        "id"
      ] as string;
      if (!tenantId) {
        logger.error("Tenant ID not found in channelData");
        await data.turnContext.sendActivity(
          "Sorry, I couldn't identify your organization. Please try again later.",
        );
        return;
      }

      /*
       * "Ask in another project" - said, or tapped under an answer given in
       * a project its asker chose: the conversation's question asked again
       * in another of their projects (askInAnotherProject).
       */
      if (
        !data.chosenProjectId &&
        MicrosoftTeamsProjectChoice.isAskInAnotherProject(cleanText) &&
        (await this.askInAnotherProject({
          activity: data.activity,
          turnContext: data.turnContext,
          tenantId: tenantId,
        }))
      ) {
        return;
      }

      /*
       * The project, by the tenant - and, for a tenant connected to several,
       * by the project its sender chose for it, the channel the message was
       * sent in and the sender's own connections.
       */
      const tenantResolution: MicrosoftTeamsTenantResolution =
        await this.resolveProjectByTenantId({
          tenantId: tenantId,
          clues: this.getProjectClues({
            activity: data.activity,
            chosenProjectId: data.chosenProjectId,
          }),
        });

      // A question for OneUptime AI, not a command.
      const isQuestion: boolean =
        !listCommand &&
        !MicrosoftTeamsHome.isHomeCommand(cleanText) &&
        (!input.command || input.command === WorkspaceCommandName.Ask);

      let projectAuth: WorkspaceProjectAuthToken | null =
        tenantResolution.projectAuth;

      // Answered in the project chosen earlier in this conversation.
      let isInConversationProject: boolean = false;

      /*
       * The name of the project a question is answered in, when its sender
       * chose it for this conversation: its answer says so.
       */
      let chosenProjectName: string | null = null;

      if (!projectAuth || !projectAuth.projectId) {
        /*
         * The help, and the answer to a misspelt command, read nothing in
         * any project: an organization connected to several projects, with
         * nothing to tell which, still gets them - as Slack answers
         * /oneuptime help at once - and so does one connected to none yet,
         * whose help says how to get started. Microsoft's store refused the
         * app while that help was "Sorry, I couldn't find your project
         * configuration".
         */
        if (!listCommand) {
          if (input.command === WorkspaceCommandName.Help) {
            await MicrosoftTeamsCommands.replyHelp({
              turnContext: data.turnContext,
              isConnected: tenantResolution.isAmbiguous,
            });
            return;
          }

          if (!input.command && input.misspelt) {
            await MicrosoftTeamsCommands.replyMisspelling({
              turnContext: data.turnContext,
              misspelt: input.misspelt,
            });
            return;
          }
        }

        /*
         * "home" from somebody in several of the organization's projects:
         * their Home, of the project they chose for it last or else the
         * first of theirs, with Switch project on it - never a question
         * which project, which the Home answers itself (MicrosoftTeamsHome).
         */
        if (
          MicrosoftTeamsHome.isHomeCommand(cleanText) &&
          !data.chosenProjectId
        ) {
          projectAuth = await MicrosoftTeamsHome.findPersonHomeProject({
            aadObjectId: MicrosoftTeamsProjectChoice.getAadObjectId(
              data.activity,
            ),
            resolution: tenantResolution.resolution,
          });
        }

        /*
         * A question nothing else ties to one project, in a conversation
         * whose project its sender chose for an earlier question: a
         * follow-up, answered there - while they are still a member there.
         */
        if (isQuestion && !data.chosenProjectId) {
          projectAuth =
            await MicrosoftTeamsProjectChoice.findConversationProject({
              activity: data.activity,
              resolution: tenantResolution.resolution,
            });
          isInConversationProject = Boolean(projectAuth?.projectId);
        }
      }

      if (
        !projectAuth ||
        !projectAuth.projectId ||
        !this.isChosenProject(projectAuth.projectId, data.chosenProjectId)
      ) {
        /*
         * Made again in the project its sender chose, which this
         * organization is no longer connected to: nothing is made in
         * another project instead, and they are told so.
         */
        if (data.chosenProjectId) {
          await MicrosoftTeamsActionAnswer.reply({
            turnContext: data.turnContext,
            answer: MicrosoftTeamsProjectChoice.getDisconnectedAnswer(),
          });
          return;
        }

        /*
         * Several projects, and nothing to tell which: asked which, with a
         * button for each project the sender is in, and made again in the
         * one they choose (MicrosoftTeamsProjectChoice).
         */
        if (
          tenantResolution.isAmbiguous &&
          (await MicrosoftTeamsProjectChoice.offer({
            turnContext: data.turnContext,
            activity: data.activity,
            resolution: tenantResolution.resolution,
            kind: MicrosoftTeamsProjectChoiceKind.Message,
            isQuestion: isQuestion,
          }))
        ) {
          return;
        }

        /*
         * Or, when that cannot be asked, told why and how to say which: a
         * question is asked again, a command run again.
         */
        await this.answerTenantResolutionFailure({
          turnContext: data.turnContext,
          resolution: tenantResolution,
          retry: {
            kind: isQuestion
              ? WorkspaceAmbiguousRetryKind.Question
              : WorkspaceAmbiguousRetryKind.Again,
          },
        });
        return;
      }

      projectId = projectAuth.projectId;
      logger.debug(
        `Found project ID: ${projectId.toString()} for tenant ID: ${tenantId}`,
      );

      /*
       * Every card this message is answered with carries its project, so a
       * form it opens is submitted there (MicrosoftTeamsCardProject).
       */
      if (tenantResolution.candidateProjectIds.length > 1) {
        MicrosoftTeamsCardProject.drawCardsFor({
          turnContext: data.turnContext,
          projectId: projectId,
        });
      }

      // "home": the sender's Home, as a card (MicrosoftTeamsHome).
      if (MicrosoftTeamsHome.isHomeCommand(cleanText)) {
        await MicrosoftTeamsHome.handleCommand({
          turnContext: data.turnContext,
          activity: data.activity,
          projectId: projectId,
        });
        return;
      }

      /*
       * A command of a product the server switched off (#7479) - "incident",
       * "maintenance", "oncall", "page", or a list of its records - is
       * answered with what happened and who can switch it on, and nothing
       * is opened or read out (WorkspaceProductRefusal).
       */
      const commandRefusal: string | null =
        await WorkspaceProductRefusal.getRefusal(
          listCommand
            ? MicrosoftTeamsCommands.getProductOfListCommand(listCommand)
            : WorkspaceProductRefusal.getProductOfCommand(input.command),
        );

      if (commandRefusal) {
        await MicrosoftTeamsActionAnswer.reply({
          turnContext: data.turnContext,
          answer: {
            markdown: mdText`${commandRefusal}`.toString(),
            text: commandRefusal,
          },
        });
        return;
      }

      if (listCommand) {
        /*
         * Teams' own lists, read as the member the sender's account is
         * connected to (MicrosoftTeamsCommands.handleListCommand).
         */
        await MicrosoftTeamsCommands.handleListCommand({
          turnContext: data.turnContext,
          activity: data.activity,
          projectId: projectId,
          listCommand: listCommand,
        });
        return;
      }
      switch (input.command) {
        case WorkspaceCommandName.Help:
          await MicrosoftTeamsCommands.replyHelp({
            turnContext: data.turnContext,
          });
          return;
        case WorkspaceCommandName.Incident:
          logger.debug("Processing the incident command");

          /*
           * "incident 42" shows incident 42 with its buttons, and plain
           * "incident" in an incident's own channel shows that incident
           * (MicrosoftTeamsIncidentMoreActions).
           */
          if (
            await MicrosoftTeamsIncidentMoreActions.handleIncidentCommand({
              turnContext: data.turnContext,
              activity: data.activity,
              projectId: projectId,
              text: input.text,
            })
          ) {
            return;
          }

          // "incident <title>" opens the form with the title filled in.
          await MicrosoftTeamsCreateCommands.handleCreateIncidentCommand({
            turnContext: data.turnContext,
            activity: data.activity,
            projectId: projectId,
            initialTitle: WorkspaceCommands.toTitle(input.text),
          });
          return;
        case WorkspaceCommandName.Maintenance:
          // "maintenance <title>" opens the form with the title filled in.
          logger.debug("Processing the maintenance command");
          await MicrosoftTeamsCreateCommands.handleCreateScheduledMaintenanceCommand(
            {
              turnContext: data.turnContext,
              activity: data.activity,
              projectId: projectId,
              initialTitle: WorkspaceCommands.toTitle(input.text),
            },
          );
          return;
        case WorkspaceCommandName.OnCall:
          await MicrosoftTeamsCommands.handleOnCallCommand({
            turnContext: data.turnContext,
            activity: data.activity,
            projectId: projectId,
          });
          return;
        case WorkspaceCommandName.Page:
          /*
           * "page @Nawaz <message>" pages at once; anything else opens
           * the Page someone card. The people are read from the
           * message's own mentions, which the text above has dropped.
           */
          await MicrosoftTeamsPage.handleCommand({
            turnContext: data.turnContext,
            activity: data.activity,
            projectId: projectId,
          });
          return;
        case WorkspaceCommandName.Ask:
        case null:
          /*
           * A command misspelt is answered with the command it looks like,
           * not by AI.
           */
          if (input.misspelt) {
            await MicrosoftTeamsCommands.replyMisspelling({
              turnContext: data.turnContext,
              misspelt: input.misspelt,
            });
            return;
          }

          /*
           * A question answered in a project its sender chose - just now,
           * or earlier in this conversation - keeps it for the
           * conversation's follow-ups (MicrosoftTeamsProjectChoice), and
           * its answer says which project that is: a chat has no threads,
           * so a question asked later in it is answered there too.
           */
          if (data.chosenProjectId || isInConversationProject) {
            await MicrosoftTeamsProjectChoice.rememberConversationProject({
              activity: data.activity,
              projectId: projectId,
            });

            // ...and the question, for "Ask in another project".
            await MicrosoftTeamsProjectChoice.rememberConversationQuestion({
              activity: data.activity,
            });

            chosenProjectName =
              await MicrosoftTeamsProjectChoice.getProjectName(projectId);
          }

          /*
           * AI Ops: any message that is not one of the explicit commands
           * above is a natural-language question for the observability
           * assistant, as is the text after "ask".
           */
          await this.answerObservabilityQuestion({
            activity: data.activity,
            turnContext: data.turnContext,
            projectId: projectId,
            question: input.text,
            chosenProjectName: chosenProjectName || undefined,
            isInChosenProject:
              data.chosenProjectId || isInConversationProject
                ? true
                : undefined,
          });
          return;
      }
    } catch (error) {
      /*
       * One reply, and no rethrow. This used to reply and then rethrow: the
       * adapter answered Teams with HTTP 500, Teams delivered the message
       * again, and every failure showed up twice (issue #4111).
       */
      /*
       * The command is named, not quoted: a free-form question can carry
       * things that do not belong in an error log. The text is in the debug
       * log above.
       */
      MicrosoftTeamsReplies.logFailure(
        `Microsoft Teams message ${(data.activity["id"] as string) || ""} (${
          commandName
            ? `"${commandName}"`
            : `a ${cleanText.length}-character question`
        }) failed`,
        error,
        {
          projectId: projectId?.toString(),
        },
      );
      await MicrosoftTeamsReplies.sendBestEffort(
        data.turnContext,
        this.getUnexpectedErrorMessage(data.activity),
      );
    }
  }

  /*
   * The reply to a message whose handling failed in a way nobody planned for.
   * It names the activity id, which the server log line carries too, so an
   * administrator can find what went wrong.
   */
  public static getUnexpectedErrorMessage(activity: JSONObject): string {
    const reference: string = (activity["id"] as string | undefined) || "";

    return mdText`Sorry, something went wrong in OneUptime while handling that message. Please try again in a minute.${
      reference
        ? mdText` If it keeps happening, ask your OneUptime administrator to look for reference ${reference} in the server logs.`
        : ""
    }`.toString();
  }

  /*
   * The last line of defence for an inbound activity whose handler threw.
   *
   * The error is logged and the turn ends normally, so CloudAdapter answers
   * Teams with 200. Letting the error through made CloudAdapter answer HTTP
   * 500, Teams delivered the activity again, and every reply the turn had
   * posted appeared twice (issue #4111). A message that got no reply yet gets
   * one; an invoke gets the response it needs, or CloudAdapter answers 501.
   *
   * This is deliberately not adapter.onTurnError: the same adapter sends
   * proactive notifications, and their callers need their errors thrown.
   */
  public static async recoverFromFailedTurn(data: {
    turnContext: TurnContext;
    error: unknown;
  }): Promise<void> {
    const { turnContext, error } = data;
    const activity: Partial<Activity> = turnContext.activity || {};

    MicrosoftTeamsReplies.logFailure(
      `Microsoft Teams ${activity.type || "unknown"} activity ${activity.id || ""} failed`,
      error,
    );

    if (activity.type === "message" && !turnContext.responded) {
      await MicrosoftTeamsReplies.sendBestEffort(
        turnContext,
        this.getUnexpectedErrorMessage(activity as unknown as JSONObject),
      );
      return;
    }

    if (activity.type === "invoke") {
      await MicrosoftTeamsReplies.sendBestEffort(turnContext, {
        type: "invokeResponse",
        value: { status: 200 },
      });
    }
  }

  /*
   * AI Ops: transient acknowledgement text the bot posts before answering. We
   * must skip these when reconstructing conversation history so the assistant
   * never treats its own "please wait" filler as a real prior turn.
   */
  private static readonly AI_OPS_ACK_TEXT: string = "Looking into it…";

  /*
   * What a question refused for AI's sake adds: the bot does more than
   * answer questions, and its other commands need no AI.
   */
  private static readonly HELP_POINTER: MarkdownText = mdText`Type **help** to see the other commands.`;

  /*
   * AI Ops: cap on how many prior turns we feed the assistant as history. The
   * engine also clamps history internally, but we keep the payload small.
   */
  private static readonly AI_OPS_MAX_HISTORY_TURNS: number = 12;

  /*
   * AI Ops: strip a Teams message body down to plain text - remove <at> bot
   * mentions and any remaining HTML tags, collapse whitespace, and trim. Teams
   * channel/chat message bodies are typically HTML (body.contentType "html").
   */
  private static toPlainTextFromTeamsMessageBody(rawContent: string): string {
    return this.stripHtmlTags(
      MicrosoftTeamsMentionText.removeMentions(rawContent),
    )
      .replace(/&nbsp;/g, " ")
      .replace(/\s+/g, " ")
      .trim();
  }

  /*
   * Plain text out of a Teams message body, which Graph and the Bot Framework
   * hand over as HTML. Removing complete tags is not enough on its own: an
   * unclosed one ("<script" with no ">" after it) matches no tag pattern, so
   * any "<" whose markup never ends goes too, and the text holds no markup
   * at all. It is read by removeHtmlMarkup (Common/Types/HtmlMarkup), the
   * walk the reaction note sync reads message bodies with too, which also
   * ends a tag only at a ">" outside a quoted attribute value and a comment
   * at its "-->", so neither leaves the rest of a value or a comment behind
   * as text. Teams
   * sends a literal "<" in a message as "&lt;", which is left encoded:
   * decoding it here would hand back what this removed.
   */
  public static stripHtmlTags(html: string): string {
    return removeHtmlMarkup(html);
  }

  /*
   * AI Ops: gather the prior turns of the current Teams conversation/thread and
   * map them to the assistant's history shape ({ role, content }, oldest-first,
   * excluding the current triggering message).
   *
   * Teams limitation: in channels a bot only receives messages that @mention it
   * (unless RSC / ChannelMessage.Read.Group is granted at install time), so
   * channel follow-ups generally require re-@mentioning the bot. 1:1 (personal)
   * chat follow-ups do not require a mention. If ids can't be parsed or the
   * Graph call fails, we degrade gracefully to no history - the caller wraps
   * this in a try/catch and never lets a history failure break the reply.
   */
  @CaptureSpan()
  private static async getConversationHistoryTurns(data: {
    activity: JSONObject;
    projectId: ObjectID;
  }): Promise<Array<{ role: "user" | "assistant"; content: string }>> {
    const { activity, projectId } = data;

    const conversation: JSONObject =
      (activity["conversation"] as JSONObject) || {};
    const channelData: JSONObject =
      (activity["channelData"] as JSONObject) || {};
    const conversationType: string =
      (conversation["conversationType"] as string) || "";
    const conversationId: string = (conversation["id"] as string) || "";
    const currentMessageId: string = (activity["id"] as string) || "";

    /*
     * The bot's id - used to classify each message as "assistant" (from the
     * bot) vs "user". This is the same id the loop-guard compares against.
     */
    const botId: string =
      ((activity["recipient"] as JSONObject)?.["id"] as string) ||
      MicrosoftTeamsAppClientId ||
      "";

    if (!conversationId) {
      return [];
    }

    // Acquire a Graph app token using the same mechanism the rest of this file uses.
    const accessToken: string = await this.getValidAccessToken({
      authToken: "",
      projectId: projectId,
    });

    // Collect raw Graph message objects (unordered; we sort at the end).
    let rawMessages: Array<JSONObject> = [];

    if (conversationType === "personal") {
      /*
       * 1:1 chat: conversation.id is the chat id. Fetch recent chat messages.
       */
      const chatId: string = conversationId;
      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get<JSONObject>({
          url: URL.fromString(
            MicrosoftTeamsHosts.getGraphUrl(
              `/chats/${encodeURIComponent(chatId)}/messages?$top=20`,
            ),
          ),
          headers: {
            Authorization: `Bearer ${accessToken}`,
            "Content-Type": "application/json",
          },
        });

      if (response instanceof HTTPErrorResponse) {
        logger.debug("Failed to fetch 1:1 chat history for AI Ops context");
        logger.debug(response);
        return [];
      }

      rawMessages = (response.data["value"] as Array<JSONObject>) || [];
    } else {
      /*
       * Channel thread: conversation.id encodes the root message id as
       * "<channelId>;messageid=<rootId>". Team & channel ids come from
       * channelData. Fetch the root message plus its replies.
       */
      const teamId: string | undefined = (channelData["team"] as JSONObject)?.[
        "id"
      ] as string;
      const channelId: string | undefined = (
        channelData["channel"] as JSONObject
      )?.["id"] as string;

      const messageIdMatch: RegExpMatchArray | null =
        conversationId.match(/messageid=(\d+)/);
      const rootMessageId: string | undefined = messageIdMatch?.[1];

      if (!teamId || !channelId || !rootMessageId) {
        logger.debug(
          "Could not parse team/channel/root message ids for AI Ops channel history; proceeding without history",
        );
        return [];
      }

      // Fetch replies in the thread.
      const repliesResponse: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get<JSONObject>({
          url: URL.fromString(
            MicrosoftTeamsHosts.getGraphUrl(
              `/teams/${teamId}/channels/${channelId}/messages/${rootMessageId}/replies?$top=20`,
            ),
          ),
          headers: {
            Authorization: `Bearer ${accessToken}`,
            "Content-Type": "application/json",
          },
        });

      if (repliesResponse instanceof HTTPErrorResponse) {
        logger.debug(
          "Failed to fetch channel thread replies for AI Ops context",
        );
        logger.debug(repliesResponse);
      } else {
        rawMessages =
          (repliesResponse.data["value"] as Array<JSONObject>) || [];
      }

      // Also fetch the root message so the original question is part of context.
      const rootResponse: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get<JSONObject>({
          url: URL.fromString(
            MicrosoftTeamsHosts.getGraphUrl(
              `/teams/${teamId}/channels/${channelId}/messages/${rootMessageId}`,
            ),
          ),
          headers: {
            Authorization: `Bearer ${accessToken}`,
            "Content-Type": "application/json",
          },
        });

      if (!(rootResponse instanceof HTTPErrorResponse) && rootResponse.data) {
        rawMessages.push(rootResponse.data);
      }
    }

    // Map each Graph message to a { role, content, createdAt, id } tuple.
    const mappedTurns: Array<{
      role: "user" | "assistant";
      content: string;
      createdAtMs: number;
      id: string;
    }> = [];

    for (const message of rawMessages) {
      const messageId: string = (message["id"] as string) || "";

      // Exclude the current triggering message - that is the live question.
      if (messageId && currentMessageId && messageId === currentMessageId) {
        continue;
      }

      const body: JSONObject = (message["body"] as JSONObject) || {};
      const rawContent: string = (body["content"] as string) || "";
      const content: string = this.toPlainTextFromTeamsMessageBody(rawContent);

      if (!content) {
        continue;
      }

      // Skip the bot's transient "Looking into it…" acknowledgements.
      if (content === this.AI_OPS_ACK_TEXT) {
        continue;
      }

      /*
       * Classify sender. Graph marks bot/app messages via from.application; a
       * matching application/user id to the bot id also means it is the bot.
       */
      const fromObj: JSONObject = (message["from"] as JSONObject) || {};
      const fromApplication: JSONObject =
        (fromObj["application"] as JSONObject) || {};
      const fromUser: JSONObject = (fromObj["user"] as JSONObject) || {};
      const fromApplicationId: string = (fromApplication["id"] as string) || "";
      const fromUserId: string = (fromUser["id"] as string) || "";

      const isFromBot: boolean =
        Boolean(fromApplication["id"]) ||
        (botId !== "" && (fromApplicationId === botId || fromUserId === botId));

      const role: "user" | "assistant" = isFromBot ? "assistant" : "user";

      const createdAtRaw: string = (message["createdDateTime"] as string) || "";
      const createdAtMs: number = createdAtRaw
        ? new Date(createdAtRaw).getTime()
        : 0;

      mappedTurns.push({
        role: role,
        content: content,
        createdAtMs: createdAtMs,
        id: messageId,
      });
    }

    // Order oldest -> newest so the assistant reads the conversation in order.
    mappedTurns.sort(
      (a: { createdAtMs: number }, b: { createdAtMs: number }): number => {
        return a.createdAtMs - b.createdAtMs;
      },
    );

    // Cap to the most recent turns.
    const cappedTurns: Array<{
      role: "user" | "assistant";
      content: string;
    }> = mappedTurns
      .slice(-this.AI_OPS_MAX_HISTORY_TURNS)
      .map((turn: { role: "user" | "assistant"; content: string }) => {
        return { role: turn.role, content: turn.content };
      });

    return cappedTurns;
  }

  /*
   * AI Ops: resolve the OneUptime user for the Teams sender, build their real
   * permission props, ask the observability assistant, and reply in the same
   * conversation with the markdown answer plus a compact "Sources" footer.
   */
  @CaptureSpan()
  private static async answerObservabilityQuestion(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    projectId: ObjectID;
    question: string;
    /*
     * The project's name, when its asker chose it for this conversation
     * (MicrosoftTeamsProjectChoice): the answer then says it was answered
     * there.
     */
    chosenProjectName?: string | undefined;
    /*
     * Answered in a project its asker chose, now or earlier in the
     * conversation: the answer offers "Ask in another project", and
     * feedback on it is reported with its project (MicrosoftTeamsAiAnswer).
     */
    isInChosenProject?: boolean | undefined;
  }): Promise<void> {
    const { activity, turnContext, projectId, question } = data;

    /*
     * Resolve the Teams user. Teams identifies the sender by their Azure AD
     * object id (aadObjectId), which is what WorkspaceUserAuthToken stores as
     * the workspaceUserId. This mirrors how handleBotInvokeActivity resolves
     * the acting user.
     */
    const fromObj: JSONObject = (activity["from"] as JSONObject) || {};
    const teamsUserId: string | undefined =
      (fromObj["aadObjectId"] as string) || undefined;

    if (!teamsUserId) {
      logger.error(
        "AAD Object ID (teamsUserId) not found in message activity from object",
        {
          projectId: projectId.toString(),
        },
      );
      await turnContext.sendActivity(
        "Sorry, I couldn't identify you. Please try again later.",
      );
      return;
    }

    // Resolve the OneUptime user linked to this Teams user.
    let oneUptimeUserId: ObjectID;
    try {
      oneUptimeUserId =
        await MicrosoftTeamsAuthAction.getOneUptimeUserIdFromTeamsUserId({
          teamsUserId: teamsUserId,
          projectId: projectId,
        });
    } catch (error) {
      // A failed lookup is not a missing account; the caller answers it.
      if (!(error instanceof MicrosoftTeamsAccountNotLinkedException)) {
        throw error;
      }

      logger.debug(
        "No OneUptime user linked to Teams user; prompting to connect account",
        {
          projectId: projectId.toString(),
          workspaceUserId: teamsUserId,
        },
      );

      /*
       * Asked to connect, mentioning them, with a Connect button - and to
       * ask again once they have: the answer is read with their permissions.
       * Once in the conversation - a channel's thread, a chat - and not on
       * each question they ask there while its button works: the card
       * stays where they asked (MicrosoftTeamsConnectPrompt.promptOnce).
       */
      const isPrompted: boolean | null =
        await MicrosoftTeamsConnectPrompt.promptOnce({
          turnContext: turnContext,
          projectId: projectId,
          description: {
            purpose: `ask ${ProductBrandingText.getProductName()} AI`,
            again: { kind: WorkspaceConnectRequestAgainKind.Question },
          },
        });

      if (isPrompted === null) {
        logger.debug(
          "Not answered: the Teams user was asked to connect their account in this conversation already",
          {
            projectId: projectId.toString(),
          },
        );
      }

      return;
    }

    // The user's real permission props - the assistant's tools run under these.
    let props: DatabaseCommonInteractionProps;
    try {
      props = await WorkspaceActionAuthorization.getProjectMemberProps({
        userId: oneUptimeUserId,
        projectId: projectId,
      });
    } catch (error) {
      // A linked Teams account whose user has since left the project.
      if (error instanceof NotAuthorizedException) {
        await turnContext.sendActivity(mdText`${error.message}`.toString());
        return;
      }

      throw error;
    }

    /*
     * The project's AI kill switch, read before we acknowledge. The catch
     * around the assistant below answers every failure with the same generic
     * "I ran into a problem" — true for a provider outage, actively wrong for
     * a setting somebody chose on purpose. Reading the switch here lets us
     * say what actually happened, and where to undo it.
     */
    if (!(await AIService.isProjectAIEnabled(projectId))) {
      logger.debug("AI Ops declined: AI is disabled for this project", {
        projectId: projectId.toString(),
      });
      await turnContext.sendActivity(
        mdText`${AI_DISABLED_MESSAGE} ${this.HELP_POINTER}`.toString(),
      );
      return;
    }

    /*
     * The project's own daily AI limits, read before we acknowledge for the
     * same reason: past a limit, the generic "I ran into a problem" would be
     * wrong about a setting somebody chose on purpose.
     */
    const reachedDailyLimit: ProjectAiDailyLimitStatus | null =
      await AIService.getReachedProjectDailyLimit({ projectId });

    if (reachedDailyLimit) {
      logger.debug(
        "AI Ops declined: the project has reached its own daily AI limit",
        {
          projectId: projectId.toString(),
        },
      );
      await turnContext.sendActivity(
        mdText`${getProjectDailyLimitMessage(reachedDailyLimit)} ${this.HELP_POINTER}`.toString(),
      );
      return;
    }

    /*
     * The project's AI credits, read before we acknowledge for the same
     * reason. A project whose credits are used up - every new project,
     * until somebody adds some - was told "I ran into a problem answering
     * that question. Please try again later" on every question, which no
     * retry answers: Microsoft's reviewers were, in the project they had
     * just created to test the app. This says so, and who can add them, and
     * where (WorkspaceAiRefusal.getCreditsRefusal).
     */
    const creditsRefusal: string | null =
      await WorkspaceAiRefusal.getCreditsRefusal(projectId);

    if (creditsRefusal) {
      logger.debug("AI Ops declined: the project's AI credits are used up", {
        projectId: projectId.toString(),
      });
      await turnContext.sendActivity(
        mdText`${creditsRefusal} ${this.HELP_POINTER}`.toString(),
      );
      return;
    }

    /*
     * Let the user know we're working on it: the assistant runs a bounded,
     * tool-grounded agent loop and can take several seconds. A personal or
     * group chat shows OneUptime typing, which goes by itself when the
     * answer comes. A channel shows no typing, so a "Looking into it…"
     * reply stands there and becomes the answer in its place: the thread
     * keeps one message, not a placeholder above every answer.
     */
    const placeholderId: string | undefined =
      await this.sendAnswerPlaceholder(turnContext);

    /*
     * Make the assistant context-aware: gather the prior turns of this
     * conversation/thread and pass them as history (oldest-first, excluding the
     * current question). Any failure here is non-fatal - we simply proceed
     * statelessly so a history problem never breaks the reply.
     */
    let history: Array<{ role: "user" | "assistant"; content: string }> = [];
    try {
      history = await this.getConversationHistoryTurns({
        activity: activity,
        projectId: projectId,
      });
      logger.debug(
        `AI Ops gathered ${history.length} prior conversation turn(s) as history`,
        {
          projectId: projectId.toString(),
        },
      );
    } catch (historyError) {
      logger.debug(
        "Failed to gather AI Ops conversation history; proceeding statelessly",
      );
      logger.debug(historyError);
      history = [];
    }

    try {
      /*
       * Loaded on demand via require(): importing the AI toolbox at module top
       * pulls the entire observability tool graph — and its database
       * infrastructure — into the core API module graph at import time, which
       * trips circular-dependency init-order crashes. Teams ChatOps is the only
       * caller, so it is resolved lazily here. A value-position dynamic
       * import() is avoided because it fails TS1323 under the consuming
       * projects' module configuration.
       */
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      const ObservabilityAssistant: typeof import("../../AI/Chat/ObservabilityAssistant").default =
        require("../../AI/Chat/ObservabilityAssistant").default;
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

      /*
       * Asked in an incident's or an alert's own channel, the question is
       * about that record, as Ask AI opened on its page knows it; and asked
       * to change something, the answer says how to from Microsoft Teams -
       * the commands typed to the bot, the buttons, or Ask AI in the
       * Dashboard - never "switch modes" (WorkspaceAiContext).
       */
      const result: ObservabilityAssistantResult =
        await ObservabilityAssistant.answerQuestion({
          projectId: projectId,
          userId: oneUptimeUserId,
          props: props,
          question: question,
          ...(history.length > 0 && { history: history }),
          feature: "Microsoft Teams ChatOps",
          chatApp: await WorkspaceAiContext.getChatApp({
            workspaceType: WorkspaceType.MicrosoftTeams,
            projectId: projectId,
            botName: MicrosoftTeamsCommands.getBotName(turnContext),
          }),
          /*
           * The project's external MCP servers, for the person who asked:
           * their tools that read, as their linked OneUptime account may
           * (#11082).
           */
          offersExternalMcpServers: true,
          pageContext: await WorkspaceAiContext.getChannelRecord({
            projectId: projectId,
            channelId: MicrosoftTeamsPage.getChannelId(activity),
            props: props,
          }),
        });

      /*
       * The answer is written from telemetry, which can carry text meant to
       * steer the model, and it is posted to a chat: it stays the Markdown
       * the model wrote, with no image, no link whose words hide where it
       * goes, no HTML tag and no mention in it, fenced code included
       * (FeedMarkdown.aiWrittenForTeams). A citation's label is text.
       */
      let replyText: MarkdownText = FeedMarkdown.aiWrittenForTeams(
        result.contentInMarkdown,
      );

      /*
       * An answer a limit stopped says so under it, in OneUptime's own
       * words with the link to the setting - placed after the model's text
       * is made safe, so the link stays a link.
       */
      if (result.stopNoteInMarkdown) {
        replyText = replyText.isEmpty()
          ? FeedMarkdown.asMarkdown(result.stopNoteInMarkdown)
          : mdText`${replyText}\n\n${FeedMarkdown.asMarkdown(result.stopNoteInMarkdown)}`;
      }

      // Build a compact "Sources" footer from the server-minted citations.
      if (result.citations && result.citations.length > 0) {
        const sourceLines: Array<MarkdownText> =
          WorkspaceAiAnswerSources.getLines(result.citations);
        replyText = mdText`${replyText}\n\n**Sources**\n${FeedMarkdown.join(sourceLines, "\n")}`;
      }

      /*
       * In a personal chat, an answer given in a project its asker chose
       * offers to ask it in another, by the compose box. A group chat or a
       * channel shows no suggested action - only who @mentions the bot is
       * answered there - so its note says how (MicrosoftTeamsProjectChoice).
       */
      const isPersonal: boolean =
        (activity["conversation"] as JSONObject | undefined)?.[
          "conversationType"
        ] === "personal";

      /*
       * Which project answered, when its asker chose it for this
       * conversation (MicrosoftTeamsProjectChoice.getAnsweredInNote).
       */
      if (data.chosenProjectName) {
        replyText = mdText`${replyText}\n\n${MicrosoftTeamsProjectChoice.getAnsweredInNote(
          data.chosenProjectName,
          { isPersonal: isPersonal },
        )}`;
      }

      /*
       * Said under every answer, and shown by Teams' own label on it: AI
       * wrote it, it may be wrong, and how to report it
       * (MicrosoftTeamsAiAnswer).
       */
      replyText = mdText`${replyText}\n\n${MicrosoftTeamsAiAnswer.getNotice()}`;

      const answerId: string | undefined = await this.sendAnswerInPlaceOf({
        turnContext: turnContext,
        placeholderId: placeholderId,
        text: replyText.toString(),
        isAiAnswer: true,
        suggestedActions:
          data.isInChosenProject && isPersonal
            ? MicrosoftTeamsProjectChoice.getAskInAnotherProjectSuggestions(
                activity,
              )
            : undefined,
      });

      /*
       * Feedback on it names the project it was answered in, which nothing
       * else the feedback carries tells (MicrosoftTeamsAiAnswer).
       */
      if (data.isInChosenProject && answerId) {
        await MicrosoftTeamsAiAnswer.rememberAnswerProject({
          activity: activity,
          messageId: answerId,
          projectId: projectId,
        });
      }
      logger.debug("AI Ops answer sent successfully using TurnContext", {
        projectId: projectId.toString(),
      });
    } catch (error) {
      /*
       * A refusal while the answer was written - its calls used up the
       * last AI credits, or crossed the day's limit - is said as it is,
       * with where to change it: "try again later" would not get past it.
       */
      const refusal: string | null =
        WorkspaceAiRefusal.getRefusalMessage(error);

      if (refusal) {
        logger.debug(
          "AI Ops declined while answering: " + refusal.substring(0, 200),
          {
            projectId: projectId.toString(),
          },
        );
      } else {
        logger.error(
          "Error answering observability question via AI Ops: " + error,
          {
            projectId: projectId.toString(),
          },
        );
      }

      await this.sendAnswerInPlaceOf({
        turnContext: turnContext,
        placeholderId: placeholderId,
        text: refusal
          ? mdText`${refusal} ${this.HELP_POINTER}`.toString()
          : "Sorry, I ran into a problem answering that question. Please try again later.",
      });
    }
  }

  /*
   * What shows while OneUptime AI writes an answer (answerObservabilityQuestion):
   * typing in a personal or group chat, nothing to remove; in a channel, a
   * "Looking into it…" reply, whose id is returned. Never throws.
   */
  private static async sendAnswerPlaceholder(
    turnContext: TurnContext,
  ): Promise<string | undefined> {
    const conversationType: unknown = (
      turnContext.activity?.conversation as { conversationType?: unknown }
    )?.conversationType;

    try {
      if (conversationType !== "channel") {
        await turnContext.sendActivity({ type: "typing" });
        return undefined;
      }

      const sent: ResourceResponse | undefined = await turnContext.sendActivity(
        this.AI_OPS_ACK_TEXT,
      );

      return sent?.id || undefined;
    } catch (ackError) {
      // A failed acknowledgement should not stop us from answering.
      logger.debug("Failed to send acknowledgement activity");
      logger.debug(ackError);
      return undefined;
    }
  }

  /*
   * The answer - or why there is none - in place of the channel's
   * placeholder; a new reply when there is none, or Teams will not change
   * it in place. An answer OneUptime AI wrote carries Teams' AI label and
   * feedback buttons either way (MicrosoftTeamsAiAnswer.toActivity), and
   * `suggestedActions` by the compose box. The id of the message that holds
   * the answer, when Teams said it.
   */
  private static async sendAnswerInPlaceOf(data: {
    turnContext: TurnContext;
    placeholderId: string | undefined;
    text: string;
    isAiAnswer?: boolean | undefined;
    // Its suggested actions: their actions and who they are for (`to`).
    suggestedActions?: JSONObject | undefined;
  }): Promise<string | undefined> {
    const answer: Partial<Activity> = data.isAiAnswer
      ? MicrosoftTeamsAiAnswer.toActivity(data.text)
      : { type: "message", text: data.text };

    if (data.suggestedActions) {
      answer.suggestedActions = data.suggestedActions as unknown as NonNullable<
        Activity["suggestedActions"]
      >;
    }

    if (data.placeholderId) {
      try {
        await data.turnContext.updateActivity({
          ...answer,
          id: data.placeholderId,
        });
        return data.placeholderId;
      } catch (updateError) {
        logger.debug(
          "Microsoft Teams did not put the answer in place of its placeholder; replying instead.",
        );
        logger.debug(updateError);
      }
    }

    const sent: ResourceResponse | undefined =
      await data.turnContext.sendActivity(answer);

    return sent?.id || undefined;
  }

  /*
   * "Ask in another project": the question this conversation keeps for
   * its sender (MicrosoftTeamsProjectChoice.rememberConversationQuestion)
   * asked again in another of their projects - the one other, at once; or,
   * with more, asked which, with a button for each but the one it was
   * answered in. Their projects are read again now. False when the words
   * are no such request here - an organization connected to one project,
   * where they are a question like any other. Never throws.
   */
  private static async askInAnotherProject(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    tenantId: string;
  }): Promise<boolean> {
    try {
      const resolution: MicrosoftTeamsTenantResolution =
        await this.resolveProjectByTenantId({
          tenantId: data.tenantId,
          clues: {
            workspaceUserId:
              MicrosoftTeamsProjectChoice.getAadObjectId(data.activity) ||
              undefined,
          },
        });

      if (resolution.candidateProjectIds.length < 2) {
        return false;
      }

      const memberProjectIds: Array<ObjectID> =
        resolution.resolution?.memberProjectIds ||
        (resolution.projectAuth?.projectId
          ? [resolution.projectAuth.projectId]
          : []);

      /*
       * A member of none of the organization's projects - connected in none
       * of them, or no longer a member where they are: the words are read
       * as anything they say is, which tells them how to connect, or that
       * they are not a member there.
       */
      if (memberProjectIds.length === 0) {
        return false;
      }

      const [question, answeredIn]: [JSONObject | null, ObjectID | null] =
        await Promise.all([
          MicrosoftTeamsProjectChoice.getConversationQuestion(data.activity),
          MicrosoftTeamsProjectChoice.getConversationProject(data.activity),
        ]);

      if (!question || !answeredIn) {
        await MicrosoftTeamsActionAnswer.reply({
          turnContext: data.turnContext,
          /*
           * In one project there is nowhere else to ask anything, and no
           * question of theirs is ever asked which project it is for.
           */
          answer:
            memberProjectIds.length < 2
              ? MicrosoftTeamsProjectChoice.getNoOtherProjectAnswer()
              : MicrosoftTeamsProjectChoice.getNoQuestionAnswer(),
        });
        return true;
      }

      const others: Array<ObjectID> = memberProjectIds.filter(
        (projectId: ObjectID): boolean => {
          return (
            projectId.toString().toLowerCase() !==
            answeredIn.toString().toLowerCase()
          );
        },
      );

      if (others.length === 0) {
        await MicrosoftTeamsActionAnswer.reply({
          turnContext: data.turnContext,
          answer: MicrosoftTeamsProjectChoice.getNoOtherProjectAnswer(),
        });
        return true;
      }

      // One other project: asked there now, as if they had chosen it.
      if (others.length === 1) {
        await this.answerTypedMessage({
          activity: question,
          turnContext: data.turnContext,
          chosenProjectId: others[0]!,
        });
        return true;
      }

      if (
        await MicrosoftTeamsProjectChoice.offer({
          turnContext: data.turnContext,
          activity: question,
          resolution: resolution.resolution,
          kind: MicrosoftTeamsProjectChoiceKind.Message,
          isQuestion: true,
          projectIds: others,
          wording: MicrosoftTeamsProjectChoice.getAskAgainWording({
            question: WorkspaceCommands.parse(
              MicrosoftTeamsMentionText.removeMentions(
                (question["text"] as string) || "",
              ).trim(),
            ).text,
            answeredIn:
              await MicrosoftTeamsProjectChoice.getProjectName(answeredIn),
          }),
        })
      ) {
        return true;
      }

      // The buttons cannot be offered: said which projects, and how to ask.
      await this.answerTenantResolutionFailure({
        turnContext: data.turnContext,
        resolution: resolution,
        retry: { kind: WorkspaceAmbiguousRetryKind.Question },
      });
      return true;
    } catch (err) {
      MicrosoftTeamsReplies.logFailure(
        "Could not ask a Microsoft Teams question in another project",
        err,
        {},
      );
      await MicrosoftTeamsReplies.sendBestEffort(
        data.turnContext,
        this.getUnexpectedErrorMessage(data.activity),
      );
      return true;
    }
  }

  @CaptureSpan()
  public static async handleBotInvokeActivity(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    /*
     * The project its presser chose for it, asked which once nothing it
     * carries told (MicrosoftTeamsProjectChoice): the press made again
     * there.
     */
    chosenProjectId?: ObjectID | undefined;
  }): Promise<void> {
    /*
     * A 👍 or 👎 on an answer from OneUptime AI (MicrosoftTeamsAiAnswer):
     * reported, and answered with Teams' own thanks. Read before the
     * buttons below - it is no card's button, and needs nobody connected.
     */
    if (MicrosoftTeamsAiAnswer.isFeedback(data.activity)) {
      await MicrosoftTeamsAiAnswer.handleFeedback({ activity: data.activity });
      return;
    }

    // Handle adaptive card button clicks via Bot Framework
    const value: JSONObject = (data.activity["value"] as JSONObject) || {};

    // Extract action type and value from the value object
    const { actionType, actionValue } = this.extractActionFromValue(value);

    logger.debug(`Bot invoke activity - Action type: ${actionType}`);
    logger.debug(`Bot invoke value: ${JSON.stringify(value)}`);

    let projectId: ObjectID | undefined = undefined;

    try {
      /*
       * A button of the question that asks which project a request is for
       * (MicrosoftTeamsProjectChoice): it reads and writes nothing itself.
       * The request it spends is made again in the project chosen, read in
       * full there.
       */
      if (MicrosoftTeamsProjectChoice.isChoiceAction(actionType)) {
        if (!data.chosenProjectId) {
          await this.answerProjectChoice({
            activity: data.activity,
            turnContext: data.turnContext,
            actionValue: actionValue,
          });
        }
        return;
      }

      /*
       * The Home's Switch project menu (MicrosoftTeamsHome): it names the
       * project it is for, and the presser's projects are read again for
       * it - whatever project the card it is on was drawn for.
       */
      if (MicrosoftTeamsHome.isSwitchProjectAction(actionType)) {
        if (!data.chosenProjectId) {
          await MicrosoftTeamsHome.switchProject({
            turnContext: data.turnContext,
            activity: data.activity,
            actionValue: actionValue,
          });
        }
        return;
      }

      // Resolve project and user context from activity
      const channelData: JSONObject =
        (data.activity["channelData"] as JSONObject) || {};
      const tenantId: string = ((channelData["tenant"] as JSONObject) || {})[
        "id"
      ] as string;
      if (!tenantId) {
        logger.error("Tenant ID not found in invoke activity");
        await data.turnContext.sendActivity(
          "Sorry, I couldn't identify your organization. Please try again later.",
        );
        return;
      }

      /*
       * The project, by the tenant - and, for a tenant connected to several,
       * by the record the card's button is about, the project the card was
       * sent for, the channel, and the sender's own connections.
       */
      const tenantResolution: MicrosoftTeamsTenantResolution =
        await this.resolveProjectByTenantId({
          tenantId: tenantId,
          clues: this.getProjectClues({
            activity: data.activity,
            actionValue: actionValue,
            chosenProjectId: data.chosenProjectId,
          }),
        });

      const resolvedProjectId: ObjectID | undefined =
        tenantResolution.projectAuth?.projectId || undefined;

      if (
        !resolvedProjectId ||
        !this.isChosenProject(resolvedProjectId, data.chosenProjectId)
      ) {
        /*
         * Made again in the project its presser chose, which this
         * organization is no longer connected to: nothing is done in
         * another project instead, and they are told so.
         */
        if (data.chosenProjectId) {
          await MicrosoftTeamsActionAnswer.reply({
            turnContext: data.turnContext,
            answer: MicrosoftTeamsProjectChoice.getDisconnectedAnswer(),
          });
          return;
        }

        /*
         * A Home button that names no project, pressed by somebody in
         * several: asked which, and made again in the one they choose. A
         * form's submission is not made again - its fields were filled in
         * for one project - and is answered as before.
         */
        if (
          tenantResolution.isAmbiguous &&
          MicrosoftTeamsProjectChoice.canMakeAgain(actionType) &&
          (await MicrosoftTeamsProjectChoice.offer({
            turnContext: data.turnContext,
            activity: data.activity,
            resolution: tenantResolution.resolution,
            kind: MicrosoftTeamsProjectChoiceKind.Press,
          }))
        ) {
          return;
        }

        await this.answerTenantResolutionFailure({
          turnContext: data.turnContext,
          resolution: tenantResolution,
        });
        return;
      }

      projectId = resolvedProjectId;

      /*
       * Every card this press is answered with carries its project, so a
       * form it opens is submitted there (MicrosoftTeamsCardProject).
       */
      if (tenantResolution.candidateProjectIds.length > 1) {
        MicrosoftTeamsCardProject.drawCardsFor({
          turnContext: data.turnContext,
          projectId: projectId,
        });
      }

      /*
       * A button or card of a product the server switched off (#7479):
       * answered where it was pressed, and nothing is opened, read out or
       * changed (WorkspaceProductRefusal).
       */
      const productRefusal: string | null =
        await WorkspaceProductRefusal.getRefusal(
          getProductOfMicrosoftTeamsAction(actionType),
        );

      if (productRefusal) {
        await MicrosoftTeamsActionAnswer.reply({
          turnContext: data.turnContext,
          answer: {
            markdown: mdText`${productRefusal}`.toString(),
            text: productRefusal,
          },
        });
        return;
      }

      const fromObj: JSONObject = ((data.activity["from"] as JSONObject) ||
        {}) as JSONObject;
      const teamsUserId: string | undefined =
        (fromObj["aadObjectId"] as string) || undefined;

      if (!teamsUserId) {
        logger.error(
          "AAD Object ID (teamsUserId) not found in invoke activity from object",
          {
            projectId: projectId.toString(),
          },
        );
        await data.turnContext.sendActivity(
          "Sorry, I couldn't identify you. Please try again later.",
        );
        return;
      }

      const userLookupParamsRes: {
        teamsUserId: string;
        projectId: ObjectID;
        aadObjectId?: string;
      } = {
        teamsUserId: teamsUserId,
        projectId: projectId,
      };

      const oneUptimeUserId: ObjectID =
        await MicrosoftTeamsAuthAction.getOneUptimeUserIdFromTeamsUserId(
          userLookupParamsRes,
        );

      /*
       * Every action runs as a current member of the project, with that
       * member's own permissions. A linked Teams account outlives the
       * membership it was linked under, so the link alone proves nothing.
       * Throws NotAuthorizedException, answered in the catch below.
       */
      const databaseProps: DatabaseCommonInteractionProps =
        await WorkspaceActionAuthorization.getProjectMemberProps({
          userId: oneUptimeUserId,
          projectId: projectId,
        });

      /*
       * A public note waiting for approval, in its approvers' personal
       * chats: Approve, Reject and the card Reject answers with.
       */
      if (
        MicrosoftTeamsPublicNoteApprovalActions.isPublicNoteApprovalAction(
          actionType,
        )
      ) {
        await MicrosoftTeamsPublicNoteApprovalActions.handle({
          actionType,
          actionValue,
          value,
          projectId,
          oneUptimeUserId,
          databaseProps,
          turnContext: data.turnContext,
        });
        return;
      }

      /*
       * A playbook step waiting for approval, on its card in a channel,
       * a chat or an approver's personal chat: Approve, Approve Some… and
       * the card it answers with, and Reject.
       */
      if (
        MicrosoftTeamsSecurityPlaybookApprovalActions.isSecurityPlaybookApprovalAction(
          actionType,
        )
      ) {
        await MicrosoftTeamsSecurityPlaybookApprovalActions.handle({
          actionType,
          actionValue,
          value,
          projectId,
          oneUptimeUserId,
          turnContext: data.turnContext,
        });
        return;
      }

      /*
       * A fix OneUptime AI proposes for approval: Review and approve, its
       * card's Approve and run, and Dismiss.
       */
      if (MicrosoftTeamsRemediationActions.isRemediationAction(actionType)) {
        await MicrosoftTeamsRemediationActions.handle({
          actionType,
          actionValue,
          projectId,
          oneUptimeUserId,
          turnContext: data.turnContext,
        });
        return;
      }

      // Handle incident actions
      if (MicrosoftTeamsIncidentActions.isIncidentAction({ actionType })) {
        await MicrosoftTeamsIncidentActions.handleBotIncidentAction({
          actionType,
          actionValue,
          value,
          projectId,
          oneUptimeUserId,
          databaseProps,
          turnContext: data.turnContext,
        });
        return;
      }

      // Handle alert actions
      if (MicrosoftTeamsAlertActions.isAlertAction({ actionType })) {
        await MicrosoftTeamsAlertActions.handleBotAlertAction({
          actionType,
          actionValue,
          value,
          projectId,
          oneUptimeUserId,
          databaseProps,
          turnContext: data.turnContext,
        });
        return;
      }

      // Handle alert episode actions
      if (
        MicrosoftTeamsAlertEpisodeActions.isAlertEpisodeAction({ actionType })
      ) {
        await MicrosoftTeamsAlertEpisodeActions.handleBotAlertEpisodeAction({
          actionType,
          actionValue,
          value,
          projectId,
          oneUptimeUserId,
          databaseProps,
          turnContext: data.turnContext,
        });
        return;
      }

      // Handle incident episode actions
      if (
        MicrosoftTeamsIncidentEpisodeActions.isIncidentEpisodeAction({
          actionType,
        })
      ) {
        await MicrosoftTeamsIncidentEpisodeActions.handleBotIncidentEpisodeAction(
          {
            actionType,
            actionValue,
            value,
            projectId,
            oneUptimeUserId,
            databaseProps,
            turnContext: data.turnContext,
          },
        );
        return;
      }

      // Handle monitor actions
      if (MicrosoftTeamsMonitorActions.isMonitorAction({ actionType })) {
        await MicrosoftTeamsMonitorActions.handleBotMonitorAction({
          actionType,
          actionValue,
          value,
          projectId,
          oneUptimeUserId,
          databaseProps,
          turnContext: data.turnContext,
        });
        return;
      }

      // Handle scheduled maintenance actions
      if (
        MicrosoftTeamsScheduledMaintenanceActions.isScheduledMaintenanceAction({
          actionType,
        })
      ) {
        await MicrosoftTeamsScheduledMaintenanceActions.handleBotScheduledMaintenanceAction(
          actionType as MicrosoftTeamsScheduledMaintenanceActionType,
          data.turnContext,
          /*
           * A form this bot sent names the event's id; a button of the
           * event's own card carries it as its value - the card is built
           * from the same blocks as the Slack message - so it is named here
           * too, or every button of that card was refused for want of it.
           */
          actionValue && !value["scheduledMaintenanceId"]
            ? { ...value, scheduledMaintenanceId: actionValue }
            : value,
          {
            userId: oneUptimeUserId.toString(),
            projectId,
            isAuthorized: true,
            authToken: "",
            payloadType: "invoke",
          } as MicrosoftTeamsRequest,
          databaseProps,
        );
        return;
      }

      // A button of the Home card (MicrosoftTeamsHome).
      if (MicrosoftTeamsHome.isHomeAction(actionType)) {
        await MicrosoftTeamsHome.handleAction({
          turnContext: data.turnContext,
          activity: data.activity,
          actionType: actionType,
          projectId: projectId,
          databaseProps: databaseProps,
        });
        return;
      }

      // The Page someone card of "page", submitted.
      if (MicrosoftTeamsPage.isPageAction(actionType)) {
        await MicrosoftTeamsPage.handleSubmit({
          turnContext: data.turnContext,
          value: value,
          projectId: projectId,
          databaseProps: databaseProps,
        });
        return;
      }

      // Handle on-call duty actions
      if (MicrosoftTeamsOnCallDutyActions.isOnCallDutyAction({ actionType })) {
        await MicrosoftTeamsOnCallDutyActions.handleBotOnCallDutyAction({
          actionType: actionType as MicrosoftTeamsOnCallDutyActionType,
          turnContext: data.turnContext,
          actionPayload: value,
          projectId: projectId,
          databaseProps: databaseProps,
        });
        return;
      }

      /*
       * A button no handler knows - from a card of an older OneUptime - is
       * answered too, rather than met with nothing at all.
       */
      logger.debug("Bot invoke activity for an action no handler takes", {
        actionType: actionType,
        projectId: projectId.toString(),
      });

      await MicrosoftTeamsActionAnswer.reply({
        turnContext: data.turnContext,
        answer: this.getUnknownButtonAnswer(),
      });
    } catch (error) {
      /*
       * Every reply below is sent best-effort: a reply that fails here must
       * not escape, or the adapter answers Teams with HTTP 500 and Teams
       * delivers the action again (issue #4111).
       */

      /*
       * The account is not connected: asked to connect it, in the
       * conversation it pressed in, mentioning them, with a Connect button
       * that connects it and then finishes the press
       * (MicrosoftTeamsConnectPrompt).
       */
      if (
        error instanceof MicrosoftTeamsAccountNotLinkedException &&
        projectId
      ) {
        logger.debug(
          "Bot invoke activity from a Teams user with no linked account",
          {
            actionType: actionType,
          },
        );
        await MicrosoftTeamsConnectPrompt.prompt({
          turnContext: data.turnContext,
          projectId: projectId,
          description: MicrosoftTeamsConnectPrompt.describe({
            actionType: actionType,
            actionValue: actionValue,
          }),
        });
        return;
      }

      /*
       * Tell the user why they were refused; the message is written for
       * them - a product switched off on the server too (#7479).
       */
      if (
        error instanceof NotAuthorizedException ||
        WorkspaceProductRefusal.isRefusal(error)
      ) {
        logger.debug("Bot invoke activity refused: " + error.message, {
          actionType: actionType,
        });
        // Placed as text: a refusal can name a label, a record or a person.
        await MicrosoftTeamsActionAnswer.reply({
          turnContext: data.turnContext,
          answer: {
            markdown: mdText`${error.message}`.toString(),
            text: error.message,
          },
        });
        return;
      }

      MicrosoftTeamsReplies.logFailure(
        "Error handling bot invoke activity",
        error,
        {
          actionType: actionType,
          projectId: projectId?.toString(),
        },
      );

      const reason: string | null =
        MicrosoftTeamsReplies.getUserFacingErrorMessage(error);

      await MicrosoftTeamsReplies.sendBestEffort(
        data.turnContext,
        reason
          ? mdText`Sorry, that action failed: ${reason}`.toString()
          : "Sorry, that action failed. Please try again later.",
      );
    }
  }

  /*
   * A press of one of the buttons that ask which project a request is for
   * (MicrosoftTeamsProjectChoice): the request kept behind it spent - only
   * by the person who made it, for a project it offered - the question
   * replaced by what was chosen, and the request made again in that
   * project. Somebody else's press, one whose request is gone and an
   * edited one are each answered with a short line mentioning whoever
   * pressed, and make nothing.
   */
  private static async answerProjectChoice(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    actionValue: string | undefined;
  }): Promise<void> {
    const taken: WorkspaceProjectChoiceTaken<MicrosoftTeamsProjectChoiceRequest> =
      await MicrosoftTeamsProjectChoice.take({
        activity: data.activity,
        actionValue: data.actionValue,
      });

    if (!taken.isTaken) {
      logger.debug(
        `A Microsoft Teams project choice spent nothing: ${taken.refusal}`,
      );
      await MicrosoftTeamsActionAnswer.reply({
        turnContext: data.turnContext,
        answer: MicrosoftTeamsProjectChoice.getRefusalAnswer(taken.refusal),
      });
      return;
    }

    const request: MicrosoftTeamsProjectChoiceRequest = taken.record.request;
    const chosenProjectId: ObjectID = taken.choice.projectId;

    await MicrosoftTeamsProjectChoice.answerChosen({
      turnContext: data.turnContext,
      replyToId:
        (data.activity["replyToId"] as string | undefined) || undefined,
      projectName: taken.choice.name,
    });

    if (request.kind === MicrosoftTeamsProjectChoiceKind.Press) {
      await this.handleBotInvokeActivity({
        activity: request.activity,
        turnContext: data.turnContext,
        chosenProjectId: chosenProjectId,
      });
      return;
    }

    await this.answerTypedMessage({
      activity: request.activity,
      turnContext: data.turnContext,
      chosenProjectId: chosenProjectId,
    });
  }

  /*
   * Whether the project a request was read in is the one its sender chose
   * for it, when they chose one.
   */
  private static isChosenProject(
    projectId: ObjectID,
    chosenProjectId: ObjectID | undefined,
  ): boolean {
    return (
      !chosenProjectId ||
      projectId.toString().toLowerCase() ===
        chosenProjectId.toString().toLowerCase()
    );
  }

  /*
   * What a button no handler knows is answered with: a button of a card an
   * older OneUptime posted, which no longer does anything. Where to go
   * instead, not what the server could not work out.
   */
  public static getUnknownButtonAnswer(): WorkspaceAnswer {
    const productName: string = ProductBrandingText.getProductName();

    return {
      markdown:
        mdText`This button no longer works. Open the record in ${productName} instead.`.toString(),
      text: "This button no longer works",
    };
  }

  @CaptureSpan()
  public static async handleConversationUpdateActivity(data: {
    activity: JSONObject;
    turnContext: TurnContext;
  }): Promise<void> {
    // Handle bot added to team/channel or members added/removed
    const membersAdded: Array<JSONObject> =
      (data.activity["membersAdded"] as Array<JSONObject>) || [];
    const membersRemoved: Array<JSONObject> =
      (data.activity["membersRemoved"] as Array<JSONObject>) || [];
    const conversation: JSONObject =
      (data.activity["conversation"] as JSONObject) || {};
    const channelData: JSONObject =
      (data.activity["channelData"] as JSONObject) || {};

    logger.debug(
      `Conversation update - Members added: ${JSON.stringify(membersAdded)}`,
    );
    logger.debug(
      `Conversation update - Members removed: ${JSON.stringify(membersRemoved)}`,
    );
    logger.debug(`Conversation: ${JSON.stringify(conversation)}`);
    logger.debug(`Channel data: ${JSON.stringify(channelData)}`);

    // Check if the bot was added
    const recipientId: string | undefined =
      data.turnContext.activity.recipient?.id;

    const botWasAdded: boolean = membersAdded.some((member: JSONObject) => {
      return member["id"] === recipientId;
    });

    const botWasRemoved: boolean = membersRemoved.some((member: JSONObject) => {
      return member["id"] === recipientId;
    });

    if (botWasAdded) {
      logger.debug("OneUptime bot was added to a Teams conversation");
      await this.captureChatFromBotActivity({
        activity: data.activity,
        turnContext: data.turnContext,
      });
      await this.captureTeamFromBotActivity({
        activity: data.activity,
        turnContext: data.turnContext,
      });
      await this.sendWelcomeAdaptiveCard(data.turnContext);
    }

    if (botWasRemoved) {
      logger.debug("OneUptime bot was removed from a Teams conversation");
      await this.removeChatFromBotActivity({
        activity: data.activity,
      });
      await this.removeTeamFromBotActivity({
        activity: data.activity,
      });
    }
  }

  @CaptureSpan()
  public static async handleInstallationUpdateActivity(data: {
    activity: JSONObject;
    turnContext: TurnContext;
  }): Promise<void> {
    // Handle bot installation/uninstallation
    const action: string = (data.activity["action"] as string) || "";
    const conversation: JSONObject =
      (data.activity["conversation"] as JSONObject) || {};

    logger.debug(`Installation update - Action: ${action}`);
    logger.debug(`Conversation: ${JSON.stringify(conversation)}`);

    /*
     * Teams sends "add-upgrade" / "remove-upgrade" when an app upgrade adds
     * or removes the bot in the manifest (per Microsoft docs, a plain
     * version bump fires no installationUpdate at all). Treat them the same
     * as add/remove. Chats installed before chat capture shipped are
     * backfilled from inbound messages in handleBotMessageActivity instead.
     */
    if (action === "add" || action === "add-upgrade") {
      logger.debug("OneUptime bot was installed");
      await this.captureChatFromBotActivity({
        activity: data.activity,
        turnContext: data.turnContext,
      });
      await this.captureTeamFromBotActivity({
        activity: data.activity,
        turnContext: data.turnContext,
      });
    } else if (action === "remove" || action === "remove-upgrade") {
      logger.debug("OneUptime bot was uninstalled");
      await this.removeChatFromBotActivity({
        activity: data.activity,
      });
      await this.removeTeamFromBotActivity({
        activity: data.activity,
      });
    }
  }

  /*
   * Resolve the OneUptime project that owns a Microsoft tenant.
   *
   * Bot activities carry a tenant id and nothing else, so the tenant is the
   * only key we can resolve a project by. A tenant may legitimately be
   * connected to more than one OneUptime project (saveChatToProjectAuthTokens
   * fans out for exactly that reason), and when that happens the tenant alone
   * does NOT identify a project.
   *
   * Previously this was a bare findOneBy, which silently returned whichever
   * row sorted first and served that project's incidents, alerts and AI
   * assistant answers to anyone in the tenant — including users with no access
   * to it. Picking arbitrarily is never right: so a tenant connected to
   * several projects is told apart by what the activity itself carries
   * (`clues`, WorkspaceProjectResolution) - the record a card's button is
   * about, the project the card was sent for or its sender chose, the
   * channel it was sent in, the projects the sender's Microsoft Teams
   * account is connected in - and refused only when none of those tells
   * (isAmbiguous): its sender is then asked which, with a button for each
   * project they are in (MicrosoftTeamsProjectChoice). Whatever the
   * activity then does, it does as the member the sender's account is
   * connected to in that project, with their own permissions. Without
   * clues, several projects are refused as before.
   */
  @CaptureSpan()
  public static async resolveProjectByTenantId(data: {
    tenantId: string;
    clues?: WorkspaceProjectClues | undefined;
  }): Promise<MicrosoftTeamsTenantResolution> {
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          projectId: true,
          authToken: true,
          workspaceProjectId: true,
          miscData: true,
        },
        /*
         * In the order the projects were connected, as Slack's are
         * (WorkspaceProjectResolver.findConnections): the question which
         * project lists them so, and a Home nobody has switched yet shows
         * the first of the person's (MicrosoftTeamsHome).
         */
        sort: {
          createdAt: SortOrder.Ascending,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    /*
     * Ambiguity is about distinct PROJECTS, not rows. Two rows pointing at the
     * same project are a data-integrity wart, not a question we cannot answer,
     * so collapse them rather than refusing to serve that tenant forever.
     */
    const seenProjectIds: Set<string> = new Set<string>();
    const usableProjectAuths: Array<WorkspaceProjectAuthToken> = [];

    for (const projectAuth of projectAuths) {
      if (!projectAuth.projectId) {
        continue;
      }

      const projectIdString: string = projectAuth.projectId.toString();

      if (seenProjectIds.has(projectIdString)) {
        continue;
      }

      seenProjectIds.add(projectIdString);
      usableProjectAuths.push(projectAuth);
    }

    if (usableProjectAuths.length === 0) {
      logger.error("Project auth not found for tenant ID: " + data.tenantId, {
        tenantId: data.tenantId,
      });
      return {
        projectAuth: null,
        isAmbiguous: false,
        candidateProjectIds: [],
      };
    }

    if (usableProjectAuths.length > 1) {
      const candidateProjectIds: Array<ObjectID> = usableProjectAuths.map(
        (projectAuth: WorkspaceProjectAuthToken) => {
          return projectAuth.projectId!;
        },
      );

      // Told apart by what the activity carries, when it carries anything.
      const resolution: WorkspaceProjectResolution | undefined = data.clues
        ? await WorkspaceProjectResolver.resolveAmong({
            workspaceType: WorkspaceType.MicrosoftTeams,
            connections: usableProjectAuths,
            clues: data.clues,
          })
        : undefined;

      if (resolution?.projectAuth) {
        logger.debug(
          `Microsoft tenant ${data.tenantId} is connected to ${usableProjectAuths.length} OneUptime projects; the activity is about one of them (${resolution.decidedBy}).`,
          {
            tenantId: data.tenantId,
            projectId: resolution.projectAuth.projectId?.toString(),
          },
        );

        return {
          projectAuth: resolution.projectAuth,
          isAmbiguous: false,
          candidateProjectIds: candidateProjectIds,
          resolution: resolution,
        };
      }

      /*
       * Not an error: its sender is asked which project they mean, with a
       * button for each they are in (MicrosoftTeamsProjectChoice), or told
       * how to say which.
       */
      logger.debug(
        `Microsoft tenant ${data.tenantId} is connected to ${usableProjectAuths.length} OneUptime projects, and nothing this bot activity carries tells which one it is about.`,
        {
          tenantId: data.tenantId,
          projectIds: candidateProjectIds
            .map((projectId: ObjectID) => {
              return projectId.toString();
            })
            .join(", "),
        },
      );

      return {
        projectAuth: null,
        isAmbiguous: true,
        candidateProjectIds: candidateProjectIds,
        ...(resolution ? { resolution: resolution } : {}),
      };
    }

    return {
      projectAuth: usableProjectAuths[0]!,
      isAmbiguous: false,
      candidateProjectIds: [usableProjectAuths[0]!.projectId!],
    };
  }

  /*
   * User-facing text for a failed tenant resolution. The two cases need
   * different remedies, so they must not share a message. An organization
   * connected to several projects is not a mistake to undo: the person says
   * which project from a channel of it. The ambiguous sentence starts with
   * WorkspaceProjectResolver.TEAMS_AMBIGUOUS_LEAD, word for word
   * (MicrosoftTeamsTenantResolution.test.ts): the troubleshooting entry in
   * the docs is headed with it.
   */
  public static getTenantResolutionFailureMessage(
    resolution: MicrosoftTeamsTenantResolution,
  ): string {
    if (resolution.isAmbiguous) {
      return "This Microsoft 365 organization is connected to more than one OneUptime project, so I can't tell which one you mean here. Try it again in a channel of the project you mean, such as one of its incident channels.";
    }

    return "Sorry, I couldn't find your project configuration. This usually means the Microsoft 365 organization you're messaging me from isn't the one connected to OneUptime. Please ask your OneUptime admin to check the Microsoft Teams integration in Project Settings. Type help to see what I can do and how to get started.";
  }

  /*
   * Tells the sender why their activity was not acted on
   * (getTenantResolutionFailureMessage) - saying more when its clues were
   * read: the projects they are in, by name, or that their account is
   * connected in none of them (WorkspaceProjectResolution), in a reply that
   * mentions them, as every refusal is (MicrosoftTeamsActionAnswer). `retry`
   * says how they make it again there: a question is asked again. Somebody
   * in several of the projects is asked which instead, with a button for
   * each (MicrosoftTeamsProjectChoice): this answers them only when the
   * buttons cannot be offered.
   */
  @CaptureSpan()
  public static async answerTenantResolutionFailure(data: {
    turnContext: TurnContext;
    resolution: MicrosoftTeamsTenantResolution;
    retry?: WorkspaceAmbiguousRetry | undefined;
  }): Promise<void> {
    if (data.resolution.isAmbiguous && data.resolution.resolution) {
      await MicrosoftTeamsActionAnswer.reply({
        turnContext: data.turnContext,
        answer: await WorkspaceProjectResolver.getAmbiguousAnswer({
          workspaceType: WorkspaceType.MicrosoftTeams,
          resolution: data.resolution.resolution,
          retry: data.retry,
        }),
      });
      return;
    }

    await data.turnContext.sendActivity(
      this.getTenantResolutionFailureMessage(data.resolution),
    );
  }

  /*
   * What an activity carries that can tell its project apart, for a tenant
   * connected to several (resolveProjectByTenantId): the channel it was
   * sent in, the sender, the record a card's button names, and the project
   * the card was sent for (MicrosoftTeamsCardProject) - or the one its
   * sender chose for it (`chosenProjectId`, MicrosoftTeamsProjectChoice).
   */
  public static getProjectClues(data: {
    activity: JSONObject;
    actionValue?: string | undefined;
    chosenProjectId?: ObjectID | undefined;
  }): WorkspaceProjectClues {
    const channelData: JSONObject =
      (data.activity["channelData"] as JSONObject | undefined) || {};
    const channel: JSONObject | undefined = channelData["channel"] as
      | JSONObject
      | undefined;
    const from: JSONObject =
      (data.activity["from"] as JSONObject | undefined) || {};
    /*
     * The project a card was sent for (MicrosoftTeamsCardProject), or the
     * one a playbook step's approval value was signed for - a card posted
     * to a channel or chat of no one project names it that way
     * (WorkspaceSecurityPlaybookApproval).
     */
    const drawnForProjectId: string | undefined =
      data.chosenProjectId?.toString() ||
      MicrosoftTeamsCardProject.readDrawnForProjectId(data.activity["value"]) ||
      WorkspaceSecurityPlaybookApproval.readValue(
        data.actionValue,
      )?.projectId.toString();

    return {
      recordIds: data.actionValue ? [data.actionValue] : [],
      channelId:
        typeof channel?.["id"] === "string"
          ? (channel["id"] as string)
          : undefined,
      workspaceUserId:
        typeof from["aadObjectId"] === "string"
          ? (from["aadObjectId"] as string)
          : undefined,
      ...(drawnForProjectId ? { drawnForProjectId: drawnForProjectId } : {}),
    };
  }

  /*
   * Chats (group chats and personal 1:1 chats) cannot be listed with the
   * app-only Graph token, so the only way OneUptime learns about them is by
   * capturing the conversation details when the OneUptime app is added to a
   * chat. These captured chats power the "post to chat" notification rules.
   */

  private static getChatTypeFromConversation(
    conversation: JSONObject,
  ): MicrosoftTeamsChatType | null {
    const conversationType: string =
      (conversation["conversationType"] as string) || "";

    if (conversationType === "personal" || conversationType === "groupChat") {
      return conversationType;
    }

    return null; // channels and meetings are not chats.
  }

  public static getChatDisplayName(data: {
    chatType: MicrosoftTeamsChatType;
    topic?: string | undefined;
    memberNames: Array<string>;
    /*
     * How many members have a name, when memberNames holds only the first
     * few of them (as stored chats do). Defaults to memberNames' own count.
     */
    memberCount?: number | undefined;
  }): string {
    const truncate: (name: string) => string = (name: string): string => {
      if (name.length <= MICROSOFT_TEAMS_CHAT_NAME_MAX_LENGTH) {
        return name;
      }

      /*
       * Cut by UTF-16 code units, but never between the two halves of an
       * emoji: a lone surrogate makes Postgres refuse the whole jsonb write
       * that carries the name.
       */
      return `${truncateToLength(name, MICROSOFT_TEAMS_CHAT_NAME_MAX_LENGTH - 1)}…`;
    };

    if (data.topic && data.topic.trim()) {
      return truncate(data.topic.trim());
    }

    const memberNames: Array<string> = this.getNonBlankNames(data.memberNames);

    if (data.chatType === "personal") {
      return memberNames[0] ? truncate(`${memberNames[0]}`) : "Personal chat";
    }

    if (memberNames.length === 0) {
      return "Group chat";
    }

    const shownNames: Array<string> = memberNames.slice(
      0,
      MICROSOFT_TEAMS_CHAT_NAME_MEMBERS_SHOWN,
    );
    const memberCount: number = Math.max(
      data.memberCount || 0,
      memberNames.length,
    );
    const remainingCount: number = memberCount - shownNames.length;

    if (remainingCount > 0) {
      return truncate(`${shownNames.join(", ")} + ${remainingCount} more`);
    }

    return truncate(shownNames.join(", "));
  }

  private static getNonBlankNames(names: Array<string>): Array<string> {
    return names.filter((name: string) => {
      return Boolean(name && name.trim());
    });
  }

  /*
   * Builds the record to store for a chat that was just heard from, on top of
   * what is already stored. Whatever could not be read this time — the name
   * (Graph refused, failed, or was not asked) or the roster (the Bot Framework
   * call failed) — is taken from the stored record instead of being dropped:
   * a failed lookup must never turn a chat's real name back into member
   * names, or member names into a bare "Group chat".
   */
  public static buildCapturedChat(data: {
    chatId: string;
    chatType: MicrosoftTeamsChatType;
    serviceUrl?: string | undefined;
    // conversation.name from the activity, when Teams sent one.
    activityTopic?: string | undefined;
    // The Graph answer; undefined when Graph was not asked.
    topicLookup?: MicrosoftTeamsChatTopicLookup | undefined;
    // The chat's human members; null when the roster could not be read.
    roster: {
      memberNames: Array<string>;
      memberAadObjectIds: Array<string>;
    } | null;
    storedChat?: MicrosoftTeamsChat | undefined;
    now: string;
  }): MicrosoftTeamsChat {
    const storedChat: MicrosoftTeamsChat | undefined = data.storedChat;
    const activityTopic: string = (data.activityTopic || "").trim();
    const lookupStatus: MicrosoftTeamsChatTopicLookupStatus | undefined =
      data.topicLookup?.status;
    const topicCleared: boolean =
      !activityTopic &&
      lookupStatus === MicrosoftTeamsChatTopicLookupStatus.NoTopic;

    let topic: string | undefined = undefined;

    if (activityTopic) {
      topic = activityTopic;
    } else if (lookupStatus === MicrosoftTeamsChatTopicLookupStatus.Found) {
      topic = data.topicLookup?.topic;
    } else if (!topicCleared) {
      topic = storedChat?.topic; // not read this time: keep the last known name.
    }

    let memberNames: Array<string> | undefined = storedChat?.memberNames?.slice(
      0,
      MICROSOFT_TEAMS_CHAT_NAME_MEMBERS_SHOWN,
    );
    let memberCount: number | undefined = storedChat?.memberCount;
    let memberAadObjectIds: Array<string> =
      storedChat?.memberAadObjectIds || [];

    if (data.roster) {
      const names: Array<string> = this.getNonBlankNames(
        data.roster.memberNames,
      );
      memberNames = names.slice(0, MICROSOFT_TEAMS_CHAT_NAME_MEMBERS_SHOWN);
      memberCount = names.length;
      memberAadObjectIds = data.roster.memberAadObjectIds;
    }

    let name: string;

    if (topic || (memberNames && memberNames.length > 0)) {
      name = this.getChatDisplayName({
        chatType: data.chatType,
        topic: topic,
        memberNames: memberNames || [],
        memberCount: memberCount,
      });
    } else if (storedChat?.name && !(topicCleared && storedChat.topic)) {
      /*
       * Nothing to build a name from this time. The stored name is still the
       * best there is — unless it was the Teams name, and Teams just said the
       * chat no longer has one.
       */
      name = storedChat.name;
    } else {
      name = this.getChatDisplayName({
        chatType: data.chatType,
        memberNames: [],
      });
    }

    const chat: MicrosoftTeamsChat = {
      id: data.chatId,
      name: name,
      chatType: data.chatType,
      serviceUrl: data.serviceUrl,
      // When the chat was first connected; hearing from it again is not that.
      addedAt: storedChat?.addedAt || data.now,
      memberAadObjectIds: memberAadObjectIds,
    };

    if (topic) {
      chat.topic = topic;
    }

    if (memberNames !== undefined) {
      chat.memberNames = memberNames;
    }

    if (memberCount !== undefined) {
      chat.memberCount = memberCount;
    }

    return chat;
  }

  /*
   * Returns true when every connected project of this tenant already has
   * this chat stored with the same service URL — i.e. there is nothing to
   * capture or refresh.
   */
  private static async isChatCapturedForTenant(data: {
    tenantId: string;
    chatId: string;
    serviceUrl?: string | undefined;
  }): Promise<boolean> {
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    if (projectAuths.length === 0) {
      return true; // no connected projects — nothing to capture into.
    }

    for (const projectAuth of projectAuths) {
      const chat: MicrosoftTeamsChat | undefined = (
        projectAuth.miscData as MicrosoftTeamsMiscData
      )?.availableChats?.[data.chatId];

      if (!chat) {
        return false;
      }

      if (data.serviceUrl && chat.serviceUrl !== data.serviceUrl) {
        return false; // stored serviceUrl is stale.
      }

      /*
       * Personal chats captured before member Entra ids were recorded cannot
       * serve as direct-message targets — treat them as stale so the next
       * activity on the chat backfills the roster.
       */
      if (
        chat.chatType === "personal" &&
        (chat.memberAadObjectIds || []).length === 0
      ) {
        return false;
      }

      /*
       * Group chats captured before member counts were stored were also
       * captured before OneUptime asked Graph for their name. Re-capture
       * them once: that stores the roster (so the name can fall back to the
       * members if the chat's name is ever removed), and reads the name if
       * the chat already lets OneUptime read it. Chats the app was added to
       * with an older manifest only allow that once the app is updated in the
       * chat, which sends no activity — Refresh Chats picks the name up then.
       * A roster that could not be read leaves the count unset, so the next
       * message tries again.
       */
      if (chat.chatType === "groupChat" && chat.memberCount === undefined) {
        return false;
      }
    }

    return true;
  }

  @CaptureSpan()
  private static async captureChatFromBotActivity(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    onlyIfMissingOrStale?: boolean | undefined;
  }): Promise<void> {
    try {
      const conversation: JSONObject =
        (data.activity["conversation"] as JSONObject) || {};

      const chatType: MicrosoftTeamsChatType | null =
        this.getChatTypeFromConversation(conversation);

      if (!chatType) {
        return; // bot was added to a team channel, not a chat.
      }

      const chatId: string = (conversation["id"] as string) || "";

      if (!chatId) {
        logger.debug("No conversation id found on chat activity. Skipping.");
        return;
      }

      const channelData: JSONObject =
        (data.activity["channelData"] as JSONObject) || {};
      const tenantId: string =
        ((channelData["tenant"] as JSONObject)?.["id"] as string) ||
        (conversation["tenantId"] as string) ||
        "";

      if (!tenantId) {
        logger.debug("No tenant id found on chat activity. Skipping.");
        return;
      }

      const activityServiceUrl: string | undefined =
        (data.activity["serviceUrl"] as string) ||
        data.turnContext.activity.serviceUrl ||
        undefined;

      /*
       * On the message-backfill path, skip the roster fetch and DB writes
       * when the chat is already captured with a fresh serviceUrl.
       */
      if (data.onlyIfMissingOrStale) {
        const alreadyCaptured: boolean = await this.isChatCapturedForTenant({
          tenantId: tenantId,
          chatId: chatId,
          serviceUrl: activityServiceUrl,
        });

        if (alreadyCaptured) {
          return;
        }
      }

      // Resolve a human friendly name for the chat.
      const activityTopic: string =
        typeof conversation["name"] === "string"
          ? (conversation["name"] as string).trim()
          : "";

      // null when the roster could not be read.
      let roster: {
        memberNames: Array<string>;
        memberAadObjectIds: Array<string>;
      } | null = null;

      try {
        const botId: string | undefined =
          data.turnContext.activity.recipient?.id;

        /*
         * TeamsInfo.getMembers is deprecated — page through the roster
         * instead. Chats return the full roster in one page in practice.
         */
        const members: Array<TeamsChannelAccount> = [];
        let continuationToken: string | undefined = undefined;
        do {
          const page: TeamsPagedMembersResult = await TeamsInfo.getPagedMembers(
            data.turnContext,
            500,
            continuationToken,
          );
          members.push(...(page.members || []));
          continuationToken = page.continuationToken;
        } while (continuationToken);

        const humanMembers: Array<TeamsChannelAccount> = members.filter(
          (member: TeamsChannelAccount) => {
            return member.id !== botId;
          },
        );

        roster = {
          memberNames: humanMembers.map((member: TeamsChannelAccount) => {
            return member.name || "";
          }),
          /*
           * The Entra object id is what maps a chat member back to the
           * OneUptime user who connected that Teams account, so personal
           * chats can serve as direct-message delivery targets.
           */
          memberAadObjectIds: humanMembers
            .map((member: TeamsChannelAccount) => {
              return member.aadObjectId || "";
            })
            .filter((aadObjectId: string) => {
              return Boolean(aadObjectId);
            }),
        };
      } catch (err) {
        logger.debug("Could not fetch chat members for chat name resolution");
        logger.debug(err);
      }

      const tenantChat: {
        projectId: ObjectID | null;
        storedChat: MicrosoftTeamsChat | undefined;
      } = await this.getTenantChatContext({
        tenantId: tenantId,
        chatId: chatId,
      });

      /*
       * Teams does not reliably put a group chat's name on its activities, so
       * a named group chat would otherwise be listed by its members. Graph has
       * the name; ask it. Personal chats have no name to find.
       */
      let topicLookup: MicrosoftTeamsChatTopicLookup | undefined = undefined;

      if (chatType === "groupChat" && !activityTopic && tenantChat.projectId) {
        topicLookup = await this.getGroupChatTopicFromGraph({
          projectId: tenantChat.projectId,
          chatId: chatId,
        });
      }

      const chat: MicrosoftTeamsChat = this.buildCapturedChat({
        chatId: chatId,
        chatType: chatType,
        serviceUrl: activityServiceUrl,
        activityTopic: activityTopic,
        topicLookup: topicLookup,
        roster: roster,
        storedChat: tenantChat.storedChat,
        now: OneUptimeDate.getCurrentDate().toISOString(),
      });

      await this.saveChatToProjectAuthTokens({
        tenantId: tenantId,
        chat: chat,
      });

      logger.debug(
        `Captured Microsoft Teams chat ${chatId} (${chat.name}) for tenant ${tenantId}`,
      );
    } catch (err) {
      logger.error("Error capturing Microsoft Teams chat from bot activity:");
      logger.error(err);
    }
  }

  @CaptureSpan()
  private static async removeChatFromBotActivity(data: {
    activity: JSONObject;
  }): Promise<void> {
    try {
      const conversation: JSONObject =
        (data.activity["conversation"] as JSONObject) || {};

      const chatType: MicrosoftTeamsChatType | null =
        this.getChatTypeFromConversation(conversation);

      if (!chatType) {
        return;
      }

      const chatId: string = (conversation["id"] as string) || "";
      const channelData: JSONObject =
        (data.activity["channelData"] as JSONObject) || {};
      const tenantId: string =
        ((channelData["tenant"] as JSONObject)?.["id"] as string) ||
        (conversation["tenantId"] as string) ||
        "";

      if (!chatId || !tenantId) {
        return;
      }

      await this.removeChatFromProjectAuthTokens({
        tenantId: tenantId,
        chatId: chatId,
      });

      logger.debug(
        `Removed Microsoft Teams chat ${chatId} for tenant ${tenantId}`,
      );
    } catch (err) {
      logger.error("Error removing Microsoft Teams chat from bot activity:");
      logger.error(err);
    }
  }

  @CaptureSpan()
  public static async saveChatToProjectAuthTokens(data: {
    tenantId: string;
    chat: MicrosoftTeamsChat;
  }): Promise<void> {
    /*
     * A tenant can be connected to more than one OneUptime project, and the
     * install event does not say which project it belongs to — so save the
     * chat on every project connected to this tenant.
     */
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          projectId: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      const miscData: MicrosoftTeamsMiscData = {
        ...((projectAuth.miscData as MicrosoftTeamsMiscData) || {}),
      } as MicrosoftTeamsMiscData;

      const isNewlyListed: boolean = !miscData.availableChats?.[data.chat.id];

      miscData.availableChats = {
        ...(miscData.availableChats || {}),
        [data.chat.id]: data.chat,
      };

      await WorkspaceProjectAuthTokenService.updateOneById({
        id: projectAuth.id!,
        data: {
          miscData: miscData,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * A chat the connection did not list until now - the app removed from
       * the chat and added again, or a connection made after the upgrade -
       * may have pages asked for in it before #9284, kept with its id cut to
       * 100 characters, that the upgrade could not put back: it puts back
       * only the chats listed then. They reach the chat again from the next
       * change of their run (#9330). A chat already listed (a re-capture,
       * a staleness refresh) had its places put back at the upgrade, so
       * nothing is done for it: this is the bot's activity path.
       */
      if (isNewlyListed && projectAuth.projectId) {
        await MicrosoftTeamsCutChatIds.restoreKeptMessages({
          projectId: projectAuth.projectId,
          chatId: data.chat.id,
          availableChats: miscData.availableChats,
        });
      }
    }
  }

  @CaptureSpan()
  public static async removeChatFromProjectAuthTokens(data: {
    tenantId: string;
    chatId: string;
  }): Promise<void> {
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      const miscData: MicrosoftTeamsMiscData = {
        ...((projectAuth.miscData as MicrosoftTeamsMiscData) || {}),
      } as MicrosoftTeamsMiscData;

      if (!miscData.availableChats || !miscData.availableChats[data.chatId]) {
        continue;
      }

      const availableChats: Record<string, MicrosoftTeamsChat> = {
        ...miscData.availableChats,
      };
      delete availableChats[data.chatId];
      miscData.availableChats = availableChats;

      await WorkspaceProjectAuthTokenService.updateOneById({
        id: projectAuth.id!,
        data: {
          miscData: miscData,
        },
        props: {
          isRoot: true,
        },
      });
    }
  }

  /*
   * What a bot activity needs to know about its tenant before storing a chat:
   * any project connected to the tenant (bot activities identify the tenant,
   * not the project, and every project of a tenant yields the same Graph app
   * token), and the chat as it is stored now, so a re-capture builds on it.
   *
   * A failed read throws: capturing without knowing what is stored would
   * overwrite a chat's real name with whatever this activity could supply.
   */
  private static async getTenantChatContext(data: {
    tenantId: string;
    chatId: string;
  }): Promise<{
    projectId: ObjectID | null;
    storedChat: MicrosoftTeamsChat | undefined;
  }> {
    let projectId: ObjectID | null = null;
    let storedChat: MicrosoftTeamsChat | undefined = undefined;

    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          projectId: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      if (!projectId && projectAuth.projectId) {
        projectId = projectAuth.projectId;
      }

      if (!storedChat) {
        storedChat = (projectAuth.miscData as MicrosoftTeamsMiscData)
          ?.availableChats?.[data.chatId];
      }
    }

    return { projectId: projectId, storedChat: storedChat };
  }

  /*
   * Reads a group chat's name from Graph (GET /chats/{id}). Only group chats
   * are looked up: their Bot Framework conversation id is also their Graph
   * chat id, and they are the only chats that can be named.
   *
   * Never throws. A refusal comes back as PermissionDenied — the app-only
   * token needs ChatSettings.Read.Chat (granted per chat, and chats the app
   * was added to before the manifest requested it do not have it) or the
   * tenant-wide Chat.ReadBasic.WhereInstalled. Pass accessToken when looking
   * up many chats, so the token is fetched once rather than once per chat.
   */
  @CaptureSpan()
  public static async getGroupChatTopicFromGraph(data: {
    projectId: ObjectID;
    chatId: string;
    accessToken?: string | undefined;
  }): Promise<MicrosoftTeamsChatTopicLookup> {
    if (!data.chatId) {
      return { status: MicrosoftTeamsChatTopicLookupStatus.Unknown };
    }

    try {
      const accessToken: string =
        data.accessToken ||
        (await this.getValidAccessToken({
          authToken: "",
          projectId: data.projectId,
        }));

      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get<JSONObject>({
          url: URL.fromString(
            MicrosoftTeamsHosts.getGraphUrl(
              `/chats/${encodeURIComponent(data.chatId)}`,
            ),
          ),
          headers: {
            Authorization: `Bearer ${accessToken}`,
            "Content-Type": "application/json",
          },
          options: {
            timeout: MICROSOFT_TEAMS_CHAT_TOPIC_LOOKUP_TIMEOUT_IN_MS,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        if (this.isGraphPermissionDeniedResponse(response)) {
          logger.debug(
            `Cannot read the name of Microsoft Teams chat ${data.chatId}: Microsoft Graph denied the request. The OneUptime app in that chat needs the ${MICROSOFT_TEAMS_CHAT_TOPIC_READ_PERMISSION} permission — update the app in the chat so Teams grants it.`,
          );
          return {
            status: MicrosoftTeamsChatTopicLookupStatus.PermissionDenied,
          };
        }

        /*
         * A 404 for a chat the bot is in would mean the Bot Framework
         * conversation id is not the Graph chat id — worth seeing in
         * production logs, unlike a passing throttle or outage.
         */
        if (response.statusCode === 404) {
          logger.warn(
            `Microsoft Graph has no chat with the id of Microsoft Teams chat ${data.chatId}, so its name cannot be read.`,
          );
        } else {
          logger.debug(`Could not read Microsoft Teams chat ${data.chatId}:`);
          logger.debug(response);
        }

        return { status: MicrosoftTeamsChatTopicLookupStatus.Unknown };
      }

      const topic: unknown = response.data?.["topic"];

      if (typeof topic === "string" && topic.trim()) {
        return {
          status: MicrosoftTeamsChatTopicLookupStatus.Found,
          topic: topic.trim(),
        };
      }

      return { status: MicrosoftTeamsChatTopicLookupStatus.NoTopic };
    } catch (err) {
      logger.debug(`Error reading Microsoft Teams chat ${data.chatId}:`);
      logger.debug(err);
      return { status: MicrosoftTeamsChatTopicLookupStatus.Unknown };
    }
  }

  // Refreshes in progress, by project: a second click joins the first.
  private static chatNameRefreshesInFlight: Map<
    string,
    Promise<MicrosoftTeamsChatNameRefreshResult>
  > = new Map();

  /*
   * What "Refresh Chats" does. Microsoft does not let an app list chats, but
   * it does let it read one it is in — so every stored group chat is re-read,
   * which fixes chats captured under their member names and picks up renames.
   *
   * A chat whose name was removed in Teams goes back to its member names when
   * they were stored with it; otherwise it keeps its current name, unless
   * that was the removed Teams name. A chat whose name could not be read is
   * left as it is and reported, so the page can say why.
   *
   * Concurrent refreshes of one project (within this App process) share a
   * single run, so a held-down button costs one pass over the chats, not one
   * per click.
   */
  public static async refreshChatNamesForProject(data: {
    projectId: ObjectID;
  }): Promise<MicrosoftTeamsChatNameRefreshResult> {
    const key: string = data.projectId.toString();

    const inFlight: Promise<MicrosoftTeamsChatNameRefreshResult> | undefined =
      this.chatNameRefreshesInFlight.get(key);

    if (inFlight) {
      return inFlight;
    }

    const refresh: Promise<MicrosoftTeamsChatNameRefreshResult> =
      this.runChatNameRefresh(data).finally(() => {
        this.chatNameRefreshesInFlight.delete(key);
      });

    this.chatNameRefreshesInFlight.set(key, refresh);

    return refresh;
  }

  @CaptureSpan()
  private static async runChatNameRefresh(data: {
    projectId: ObjectID;
  }): Promise<MicrosoftTeamsChatNameRefreshResult> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    const storedChats: Record<string, MicrosoftTeamsChat> =
      (projectAuth?.miscData as MicrosoftTeamsMiscData | undefined)
        ?.availableChats || {};

    const result: MicrosoftTeamsChatNameRefreshResult = {
      chats: { ...storedChats },
      permissionDeniedChatIds: [],
      failedChatIds: [],
    };

    const tenantId: string | undefined = projectAuth?.workspaceProjectId;

    const groupChats: Array<MicrosoftTeamsChat> = Object.values(
      storedChats,
    ).filter((chat: MicrosoftTeamsChat) => {
      return Boolean(chat && chat.id && chat.chatType === "groupChat");
    });

    if (!tenantId || groupChats.length === 0) {
      return result;
    }

    /*
     * One token for every lookup. Without one nothing can be read, and that
     * is a failure the caller must see — not a refresh that silently changed
     * nothing.
     */
    const accessToken: string = await this.getValidAccessToken({
      authToken: "",
      projectId: data.projectId,
    });

    const updates: Record<string, MicrosoftTeamsChatNameUpdate> = {};

    for (
      let index: number = 0;
      index < groupChats.length;
      index += MICROSOFT_TEAMS_CHAT_TOPIC_LOOKUP_CONCURRENCY
    ) {
      const batch: Array<MicrosoftTeamsChat> = groupChats.slice(
        index,
        index + MICROSOFT_TEAMS_CHAT_TOPIC_LOOKUP_CONCURRENCY,
      );

      const lookups: Array<MicrosoftTeamsChatTopicLookup> = await Promise.all(
        batch.map((chat: MicrosoftTeamsChat) => {
          return this.getGroupChatTopicFromGraph({
            projectId: data.projectId,
            chatId: chat.id,
            accessToken: accessToken,
          });
        }),
      );

      batch.forEach((chat: MicrosoftTeamsChat, batchIndex: number) => {
        const lookup: MicrosoftTeamsChatTopicLookup = lookups[batchIndex]!;

        if (
          lookup.status === MicrosoftTeamsChatTopicLookupStatus.PermissionDenied
        ) {
          result.permissionDeniedChatIds.push(chat.id);
          return;
        }

        if (lookup.status === MicrosoftTeamsChatTopicLookupStatus.Unknown) {
          result.failedChatIds.push(chat.id);
          return;
        }

        const update: MicrosoftTeamsChatNameUpdate = this.getChatNameUpdate({
          chat: chat,
          lookup: lookup,
        });

        if (update.name !== chat.name || update.topic !== chat.topic) {
          updates[chat.id] = update;
        }
      });
    }

    if (Object.keys(updates).length > 0) {
      await this.renameChatsInProjectAuthTokens({
        tenantId: tenantId,
        chatNames: updates,
      });
    }

    /*
     * What is stored now, whether or not anything was renamed: a chat
     * removed while names were being read is gone, and is not reported.
     */
    result.chats = await this.getChatsForProject({
      projectId: data.projectId,
    });

    return result;
  }

  // The name a stored group chat gets from a lookup that Graph answered.
  private static getChatNameUpdate(data: {
    chat: MicrosoftTeamsChat;
    lookup: MicrosoftTeamsChatTopicLookup;
  }): MicrosoftTeamsChatNameUpdate {
    const chat: MicrosoftTeamsChat = data.chat;

    if (
      data.lookup.status === MicrosoftTeamsChatTopicLookupStatus.Found &&
      data.lookup.topic
    ) {
      return {
        name: this.getChatDisplayName({
          chatType: chat.chatType,
          topic: data.lookup.topic,
          memberNames: [],
        }),
        topic: data.lookup.topic,
      };
    }

    // The chat has no name in Teams.
    if (chat.memberNames && chat.memberNames.length > 0) {
      return {
        name: this.getChatDisplayName({
          chatType: chat.chatType,
          memberNames: chat.memberNames,
          memberCount: chat.memberCount,
        }),
      };
    }

    /*
     * No members to name it after. Keep the current name — unless it was the
     * Teams name that has just been removed.
     */
    return {
      name: chat.topic
        ? this.getChatDisplayName({ chatType: chat.chatType, memberNames: [] })
        : chat.name,
    };
  }

  /*
   * Sets the name (and the Teams name it came from) of chats already stored
   * for a tenant, on every connected project. Only those fields are written,
   * onto each record as it is now — a chat removed or re-captured while names
   * were being looked up is neither resurrected nor rolled back.
   */
  @CaptureSpan()
  public static async renameChatsInProjectAuthTokens(data: {
    tenantId: string;
    chatNames: Record<string, MicrosoftTeamsChatNameUpdate>;
  }): Promise<void> {
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      const miscData: MicrosoftTeamsMiscData = {
        ...((projectAuth.miscData as MicrosoftTeamsMiscData) || {}),
      } as MicrosoftTeamsMiscData;

      const availableChats: Record<string, MicrosoftTeamsChat> = {
        ...(miscData.availableChats || {}),
      };

      let changed: boolean = false;

      for (const [chatId, update] of Object.entries(data.chatNames)) {
        const existingChat: MicrosoftTeamsChat | undefined =
          availableChats[chatId];

        if (
          !existingChat ||
          (existingChat.name === update.name &&
            existingChat.topic === update.topic)
        ) {
          continue;
        }

        const renamedChat: MicrosoftTeamsChat = {
          ...existingChat,
          name: update.name,
        };

        if (update.topic) {
          renamedChat.topic = update.topic;
        } else {
          delete renamedChat.topic;
        }

        availableChats[chatId] = renamedChat;
        changed = true;
      }

      if (!changed) {
        continue;
      }

      miscData.availableChats = availableChats;

      await WorkspaceProjectAuthTokenService.updateOneById({
        id: projectAuth.id!,
        data: {
          miscData: miscData,
        },
        props: {
          isRoot: true,
        },
      });
    }
  }

  @CaptureSpan()
  public static async getChatsForProject(data: {
    projectId: ObjectID;
  }): Promise<Record<string, MicrosoftTeamsChat>> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth || !projectAuth.miscData) {
      return {};
    }

    return (
      (projectAuth.miscData as MicrosoftTeamsMiscData).availableChats || {}
    );
  }

  /*
   * Record that the OneUptime app was installed into a team.
   *
   * Team installs arrive as conversationUpdate / installationUpdate activities
   * whose conversation is a channel. captureChatFromBotActivity drops those
   * (channels are not chats), so before this existed we threw away the only
   * signal that tells us a proactive channel post will be accepted.
   */
  /*
   * The AAD group id for a team, which is what Graph calls the team id and what
   * every notification rule stores. Teams normally puts it on the activity as
   * channelData.team.aadGroupId; when it does not, the team's details from
   * the Bot Connector have it (BotFrameworkRouting.getTeamDetails). Returns
   * undefined rather than throwing — a missing group id degrades the
   * record, it does not invalidate the install.
   */
  public static async resolveGraphTeamIdFromBotActivity(data: {
    team: JSONObject | undefined;
    turnContext: TurnContext;
  }): Promise<string | undefined> {
    const aadGroupIdOnActivity: string =
      (data.team?.["aadGroupId"] as string) || "";

    if (aadGroupIdOnActivity) {
      return aadGroupIdOnActivity;
    }

    try {
      // On the bot's HttpClient: TeamsInfo's own client takes no route.
      const teamDetails: TeamDetails = await BotFrameworkRouting.getTeamDetails(
        data.turnContext,
      );

      return teamDetails?.aadGroupId || undefined;
    } catch (err) {
      /*
       * Uninstall activities are the common case here: the bot is already out
       * of the team by the time we ask, so the call fails. Uninstall matches on
       * the thread id anyway, so this is not worth an error-level log.
       */
      logger.debug(
        "Could not resolve the Graph team id for a Microsoft Teams install:",
      );
      logger.debug(err);
      return undefined;
    }
  }

  /*
   * installedTeams re-keyed by Graph team id, which is the id every caller
   * outside the bot handlers actually holds. Records that could not be resolved
   * to a group id are dropped: they cannot answer "is this team installed?" for
   * a notification rule, and including them under their thread id would only
   * invite the same confusion this replaced.
   */
  public static indexInstalledTeamsByGraphTeamId(
    installedTeams: Record<string, MicrosoftTeamsInstalledTeam> | undefined,
  ): Record<string, MicrosoftTeamsInstalledTeam> {
    const index: Record<string, MicrosoftTeamsInstalledTeam> = {};

    for (const installedTeam of Object.values(installedTeams || {})) {
      const graphTeamId: string | undefined =
        installedTeam?.graphTeamId || undefined;

      if (!graphTeamId) {
        continue;
      }

      index[graphTeamId] = installedTeam;
    }

    return index;
  }

  /*
   * The people of a team OneUptime's app is installed in, as the Bot
   * Connector tells them (the team's roster): each one's Microsoft Entra
   * object id, email address and name. A tag can only hold a team's
   * members, and this is how the on-call user group sync finds them by
   * their OneUptime email address - without a Microsoft Graph permission to
   * read people. Null when OneUptime does not know the app to be in the
   * team, since only then can its bot read the roster. Throws when the Bot
   * Connector refuses.
   */
  @CaptureSpan()
  public static async getTeamRoster(data: {
    projectId: ObjectID;
    // The team's Microsoft Graph id.
    teamId: string;
  }): Promise<Array<MicrosoftTeamsRosterMember> | null> {
    if (!MicrosoftTeamsAppClientId) {
      return null;
    }

    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    const miscData: MicrosoftTeamsMiscData | undefined =
      projectAuth?.miscData as MicrosoftTeamsMiscData | undefined;

    const installedTeam: MicrosoftTeamsInstalledTeam | undefined =
      this.indexInstalledTeamsByGraphTeamId(miscData?.installedTeams)[
        data.teamId
      ];

    if (!projectAuth || !installedTeam || !installedTeam.teamsThreadId) {
      return null;
    }

    const teamsThreadId: string = installedTeam.teamsThreadId;

    const conversationReference: ConversationReference = {
      bot: {
        id: MicrosoftTeamsAppClientId,
        name: "OneUptime Bot",
      },
      conversation: {
        id: teamsThreadId,
        isGroup: true,
        conversationType: "channel",
        tenantId: projectAuth.workspaceProjectId || undefined,
      } as ConversationReference["conversation"],
      channelId: "msteams",
      serviceUrl: MicrosoftTeamsServiceUrl.resolve(installedTeam.serviceUrl),
    };

    const members: Array<TeamsChannelAccount> = [];

    await this.getBotAdapter().continueConversationAsync(
      MicrosoftTeamsAppClientId,
      conversationReference,
      async (context: TurnContext) => {
        let continuationToken: string | undefined = undefined;

        do {
          const page: TeamsPagedMembersResult =
            await TeamsInfo.getPagedTeamMembers(
              context,
              teamsThreadId,
              500,
              continuationToken,
            );

          members.push(...(page.members || []));
          continuationToken = page.continuationToken || undefined;
        } while (
          continuationToken &&
          members.length < MICROSOFT_TEAMS_MAX_ROSTER_MEMBERS
        );
      },
    );

    return members
      .filter((member: TeamsChannelAccount): boolean => {
        return Boolean(member?.aadObjectId);
      })
      .map((member: TeamsChannelAccount): MicrosoftTeamsRosterMember => {
        return {
          aadObjectId: member.aadObjectId!,
          email: (member.email || "").trim(),
          userPrincipalName: (member.userPrincipalName || "").trim(),
          name: (member.name || "").trim(),
        };
      });
  }

  /*
   * The stored record for a team in a tenant, if any, matched on either id.
   * Used to keep the message-driven backfill cheap.
   */
  public static async getInstalledTeamForTenant(data: {
    tenantId: string;
    teamsThreadId?: string | undefined;
    graphTeamId?: string | undefined;
  }): Promise<MicrosoftTeamsInstalledTeam | null> {
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      const miscData: MicrosoftTeamsMiscData =
        (projectAuth.miscData as MicrosoftTeamsMiscData) || {};

      for (const existingTeam of Object.values(miscData.installedTeams || {})) {
        if (
          this.isSameInstalledTeam({
            team: existingTeam,
            graphTeamId: data.graphTeamId,
            teamsThreadId: data.teamsThreadId,
          })
        ) {
          return existingTeam;
        }
      }
    }

    return null;
  }

  @CaptureSpan()
  public static async captureTeamFromBotActivity(data: {
    activity: JSONObject;
    turnContext: TurnContext;
    onlyIfMissingOrStale?: boolean | undefined;
  }): Promise<void> {
    try {
      const channelData: JSONObject =
        (data.activity["channelData"] as JSONObject) || {};

      const team: JSONObject | undefined = channelData["team"] as
        | JSONObject
        | undefined;

      const teamsThreadId: string = (team?.["id"] as string) || "";

      if (!teamsThreadId) {
        // Not a team-scoped activity (personal or group chat). Nothing to do.
        return;
      }

      const tenantId: string =
        ((channelData["tenant"] as JSONObject)?.["id"] as string) || "";

      if (!tenantId) {
        logger.debug("No tenant id found on team activity. Skipping.");
        return;
      }

      const activityServiceUrl: string | undefined =
        (data.activity["serviceUrl"] as string) ||
        data.turnContext.activity.serviceUrl ||
        undefined;

      /*
       * The backfill runs on every inbound channel message, so it must be cheap
       * once the team is already on record: one read, then nothing. Without this
       * every message meant a write, and now potentially a Bot Framework call to
       * resolve the group id as well. A record that is missing the group id, or
       * whose serviceUrl has moved, is still worth redoing.
       */
      if (data.onlyIfMissingOrStale) {
        const existingTeam: MicrosoftTeamsInstalledTeam | null =
          await this.getInstalledTeamForTenant({
            tenantId: tenantId,
            teamsThreadId: teamsThreadId,
            graphTeamId: (team?.["aadGroupId"] as string) || undefined,
          });

        if (
          existingTeam &&
          existingTeam.graphTeamId &&
          existingTeam.serviceUrl === activityServiceUrl
        ) {
          return;
        }
      }

      /*
       * The send path looks installs up by Graph team id, so resolving it here
       * is what makes the record usable at all. Teams puts it on the activity
       * as aadGroupId most of the time; when it does not, one Bot Framework
       * call gets it. A record without it is still worth keeping for the
       * serviceUrl and for uninstall matching, it just cannot be matched to a
       * notification rule.
       */
      const graphTeamId: string | undefined =
        await this.resolveGraphTeamIdFromBotActivity({
          team: team,
          turnContext: data.turnContext,
        });

      const installedTeam: MicrosoftTeamsInstalledTeam = {
        id: graphTeamId || teamsThreadId,
        graphTeamId: graphTeamId,
        teamsThreadId: teamsThreadId,
        name: (team?.["name"] as string) || undefined,
        serviceUrl: activityServiceUrl,
        addedAt: OneUptimeDate.getCurrentDate().toISOString(),
      };

      await this.saveTeamToProjectAuthTokens({
        tenantId: tenantId,
        team: installedTeam,
      });

      logger.debug(
        `Captured Microsoft Teams team install ${installedTeam.id} (thread ${teamsThreadId}, graph ${graphTeamId || "unresolved"}) for tenant ${tenantId}`,
      );
    } catch (err) {
      logger.error("Error capturing Microsoft Teams team from bot activity:");
      logger.error(err);
    }
  }

  @CaptureSpan()
  public static async removeTeamFromBotActivity(data: {
    activity: JSONObject;
  }): Promise<void> {
    try {
      const channelData: JSONObject =
        (data.activity["channelData"] as JSONObject) || {};

      const team: JSONObject | undefined = channelData["team"] as
        | JSONObject
        | undefined;

      const teamsThreadId: string = (team?.["id"] as string) || "";
      const tenantId: string =
        ((channelData["tenant"] as JSONObject)?.["id"] as string) || "";

      if (!teamsThreadId || !tenantId) {
        return;
      }

      /*
       * Uninstall matches on both ids because we cannot know which one the
       * record was keyed by: the bot is already out of the team, so
       * getTeamDetails will not answer, and records written before this shipped
       * only have a thread id. aadGroupId is still on the activity often enough
       * to be worth passing through.
       */
      await this.removeTeamFromProjectAuthTokens({
        tenantId: tenantId,
        teamsThreadId: teamsThreadId,
        graphTeamId: (team?.["aadGroupId"] as string) || undefined,
      });

      logger.debug(
        `Removed Microsoft Teams team install ${teamsThreadId} for tenant ${tenantId}`,
      );
    } catch (err) {
      logger.error("Error removing Microsoft Teams team from bot activity:");
      logger.error(err);
    }
  }

  @CaptureSpan()
  public static async saveTeamToProjectAuthTokens(data: {
    tenantId: string;
    team: MicrosoftTeamsInstalledTeam;
  }): Promise<void> {
    /*
     * Same fan-out reasoning as saveChatToProjectAuthTokens: the install event
     * does not say which project it belongs to, so record it on every project
     * connected to this tenant.
     */
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      const miscData: MicrosoftTeamsMiscData = {
        ...((projectAuth.miscData as MicrosoftTeamsMiscData) || {}),
      } as MicrosoftTeamsMiscData;

      /*
       * Drop any other record describing the same team before inserting. A
       * team captured before the group id was resolvable sits under its thread
       * id, and re-capturing it under the group id would otherwise leave two
       * records for one team — one of which can never be matched or removed.
       */
      const installedTeams: Record<string, MicrosoftTeamsInstalledTeam> = {};

      for (const [key, existingTeam] of Object.entries(
        miscData.installedTeams || {},
      )) {
        if (
          this.isSameInstalledTeam({
            team: existingTeam,
            graphTeamId: data.team.graphTeamId,
            teamsThreadId: data.team.teamsThreadId,
          })
        ) {
          continue;
        }

        installedTeams[key] = existingTeam;
      }

      installedTeams[data.team.id] = data.team;
      miscData.installedTeams = installedTeams;

      await WorkspaceProjectAuthTokenService.updateOneById({
        id: projectAuth.id!,
        data: {
          miscData: miscData,
        },
        props: {
          isRoot: true,
        },
      });
    }
  }

  /*
   * Whether a stored record describes the team identified by either id. Matches
   * on the record's explicit ids and on its key, so records written before
   * teamsThreadId existed — where the thread id is only in `id` — still match.
   * Ids are compared case-sensitively, as Microsoft returns them.
   */
  public static isSameInstalledTeam(data: {
    team: MicrosoftTeamsInstalledTeam | undefined;
    graphTeamId?: string | undefined;
    teamsThreadId?: string | undefined;
  }): boolean {
    if (!data.team) {
      return false;
    }

    if (
      data.graphTeamId &&
      (data.team.graphTeamId === data.graphTeamId ||
        data.team.id === data.graphTeamId)
    ) {
      return true;
    }

    if (
      data.teamsThreadId &&
      (data.team.teamsThreadId === data.teamsThreadId ||
        data.team.id === data.teamsThreadId)
    ) {
      return true;
    }

    return false;
  }

  @CaptureSpan()
  public static async removeTeamFromProjectAuthTokens(data: {
    tenantId: string;
    teamsThreadId?: string | undefined;
    graphTeamId?: string | undefined;
  }): Promise<void> {
    const projectAuths: Array<WorkspaceProjectAuthToken> =
      await WorkspaceProjectAuthTokenService.findBy({
        query: {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceProjectId: data.tenantId,
        },
        select: {
          _id: true,
          miscData: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    for (const projectAuth of projectAuths) {
      const miscData: MicrosoftTeamsMiscData = {
        ...((projectAuth.miscData as MicrosoftTeamsMiscData) || {}),
      } as MicrosoftTeamsMiscData;

      if (!miscData.installedTeams) {
        continue;
      }

      const installedTeams: Record<string, MicrosoftTeamsInstalledTeam> = {};
      let removedAny: boolean = false;

      for (const [key, existingTeam] of Object.entries(
        miscData.installedTeams,
      )) {
        if (
          this.isSameInstalledTeam({
            team: existingTeam,
            graphTeamId: data.graphTeamId,
            teamsThreadId: data.teamsThreadId,
          })
        ) {
          removedAny = true;
          continue;
        }

        installedTeams[key] = existingTeam;
      }

      if (!removedAny) {
        continue;
      }

      miscData.installedTeams = installedTeams;

      await WorkspaceProjectAuthTokenService.updateOneById({
        id: projectAuth.id!,
        data: {
          miscData: miscData,
        },
        props: {
          isRoot: true,
        },
      });
    }
  }

  @CaptureSpan()
  public static async getInstalledTeamsForProject(data: {
    projectId: ObjectID;
  }): Promise<Record<string, MicrosoftTeamsInstalledTeam>> {
    const projectAuth: WorkspaceProjectAuthToken | null =
      await WorkspaceProjectAuthTokenService.getProjectAuth({
        projectId: data.projectId,
        workspaceType: WorkspaceType.MicrosoftTeams,
      });

    if (!projectAuth || !projectAuth.miscData) {
      return {};
    }

    return (
      (projectAuth.miscData as MicrosoftTeamsMiscData).installedTeams || {}
    );
  }

  /**
   * Process Bot Framework activity using the botbuilder SDK adapter.processActivity
   * This replaces the manual JWT validation and activity handling with proper SDK methods
   */
  @CaptureSpan()
  public static async processBotActivity(
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<void> {
    logger.debug(
      "Processing Bot Framework activity using adapter.processActivity",
    );
    logger.debug("Request body: " + JSON.stringify(req.body, null, 2));

    try {
      if (!MicrosoftTeamsAppClientId || !MicrosoftTeamsAppClientSecret) {
        logger.error("Microsoft Teams App credentials not configured");
        res.status(500).json({ error: "Bot credentials not configured" });
        return;
      }

      // Extract tenant ID from the activity
      const tenantId: string = req.body?.channelData?.tenant?.id;
      if (!tenantId) {
        logger.error("Tenant ID not found in activity channelData");
        res.status(400).json({ error: "Invalid activity: missing tenant ID" });
        return;
      }

      // Get Bot Framework adapter
      const adapter: CloudAdapter = this.getBotAdapter();

      // Create custom activity handler class that extends TeamsActivityHandler
      class OneUptimeTeamsActivityHandler extends TeamsActivityHandler {
        public constructor() {
          super();

          // Set up message handlers using the proper API
          this.onMessage(
            async (context: TurnContext, next: () => Promise<void>) => {
              logger.debug(
                "Handling message activity: " +
                  JSON.stringify(context.activity),
              );
              await MicrosoftTeamsUtil.handleBotMessageActivity({
                activity: context.activity as unknown as JSONObject,
                turnContext: context,
              });
              await next();
            },
          );

          this.onMembersAdded(
            async (context: TurnContext, next: () => Promise<void>) => {
              logger.debug(
                "Handling members added activity: " +
                  JSON.stringify(context.activity),
              );
              await MicrosoftTeamsUtil.handleConversationUpdateActivity({
                activity: context.activity as unknown as JSONObject,
                turnContext: context,
              });
              await next();
            },
          );

          this.onMembersRemoved(
            async (context: TurnContext, next: () => Promise<void>) => {
              logger.debug(
                "Handling members removed activity: " +
                  JSON.stringify(context.activity),
              );
              await MicrosoftTeamsUtil.handleConversationUpdateActivity({
                activity: context.activity as unknown as JSONObject,
                turnContext: context,
              });
              await next();
            },
          );

          this.onInstallationUpdateAdd(
            async (context: TurnContext, next: () => Promise<void>) => {
              logger.debug(
                "Handling installation update add activity: " +
                  JSON.stringify(context.activity),
              );
              await MicrosoftTeamsUtil.handleInstallationUpdateActivity({
                activity: context.activity as unknown as JSONObject,
                turnContext: context,
              });
              await next();
            },
          );

          this.onInstallationUpdateRemove(
            async (context: TurnContext, next: () => Promise<void>) => {
              logger.debug(
                "Handling installation update remove activity: " +
                  JSON.stringify(context.activity),
              );
              await MicrosoftTeamsUtil.handleInstallationUpdateActivity({
                activity: context.activity as unknown as JSONObject,
                turnContext: context,
              });
              await next();
            },
          );
        }

        protected override async onInvokeActivity(
          context: TurnContext,
        ): Promise<any> {
          logger.debug(
            "Handling invoke activity: " + JSON.stringify(context.activity),
          );

          /*
           * A card's typeahead search - the Create New Incident card's
           * Affected Resources, as the person types: answered with its
           * results, as the member in the card's project, and nothing else
           * (MicrosoftTeamsAffectedResources). It is no button's press.
           */
          if (
            MicrosoftTeamsAffectedResources.isSearch(
              context.activity as unknown as JSONObject,
            )
          ) {
            return await MicrosoftTeamsAffectedResources.answerSearch({
              activity: context.activity as unknown as JSONObject,
            });
          }

          await MicrosoftTeamsUtil.handleBotInvokeActivity({
            activity: context.activity as unknown as JSONObject,
            turnContext: context,
          });
          // Return empty response for invoke activities
          return { status: 200 };
        }
      }

      // Create activity handler instance
      const activityHandler: TeamsActivityHandler =
        new OneUptimeTeamsActivityHandler();

      // Use the adapter's process method with Express-style req/res
      await adapter.process(req, res, async (context: TurnContext) => {
        logger.debug(
          "Processing activity with TurnContext: " +
            JSON.stringify({
              activityType: context.activity.type,
              activityId: context.activity.id,
              from: context.activity.from?.name,
              conversationId: context.activity.conversation?.id,
            }),
        );

        try {
          // Run the activity through our activity handler
          await activityHandler.run(context);
        } catch (error) {
          // Never answer Teams with a 500; see recoverFromFailedTurn.
          await MicrosoftTeamsUtil.recoverFromFailedTurn({
            turnContext: context,
            error: error,
          });
        }
      });

      logger.debug("Bot Framework activity processed successfully");
    } catch (error) {
      logger.error("Error processing Bot Framework activity: " + error);
      if (!res.headersSent) {
        res.status(500).json({ error: "Failed to process bot activity" });
      }
    }
  }

  /*
   * The hello when the app is added: a person's own chat gets their Home
   * (MicrosoftTeamsHome.sendPersonalWelcome), a team or a group chat a short
   * welcome - what OneUptime does there and where its notifications are set
   * up - in the words Slack's channel hello says (SlackWelcome). Sent once a
   * turn; never throws.
   */
  private static async sendWelcomeAdaptiveCard(
    turnContext: TurnContext,
  ): Promise<void> {
    try {
      const hasAlreadySent: boolean = Boolean(
        turnContext.turnState.get(this.WELCOME_CARD_STATE_KEY),
      );

      if (hasAlreadySent) {
        logger.debug(
          "Welcome adaptive card already sent earlier in this turn, skipping duplicate send",
        );
        return;
      }

      turnContext.turnState.set(this.WELCOME_CARD_STATE_KEY, true);

      const activity: JSONObject =
        turnContext.activity as unknown as JSONObject;
      const conversation: JSONObject =
        (activity["conversation"] as JSONObject | undefined) || {};
      const tenantId: string =
        ((
          (activity["channelData"] as JSONObject | undefined)?.["tenant"] as
            | JSONObject
            | undefined
        )?.["id"] as string | undefined) ||
        (conversation["tenantId"] as string | undefined) ||
        "";

      const resolution: MicrosoftTeamsTenantResolution | null = tenantId
        ? await this.resolveProjectByTenantId({
            tenantId: tenantId,
            clues: this.getProjectClues({ activity: activity }),
          })
        : null;
      const isPersonal: boolean =
        conversation["conversationType"] === "personal";

      /*
       * Somebody in several of the organization's projects, adding the app
       * for themselves: welcomed with their Home - the project they chose
       * for it last, or the first of theirs, with Switch project on it -
       * not a hello that names none (MicrosoftTeamsHome).
       */
      const personHome: WorkspaceProjectAuthToken | null =
        isPersonal && resolution?.isAmbiguous
          ? await MicrosoftTeamsHome.findPersonHomeProject({
              aadObjectId: MicrosoftTeamsProjectChoice.getAadObjectId(activity),
              resolution: resolution.resolution,
            })
          : null;

      const projectId: ObjectID | null =
        resolution?.projectAuth?.projectId || personHome?.projectId || null;

      // Its Home's buttons act in its project (MicrosoftTeamsCardProject).
      if (
        projectId &&
        resolution &&
        resolution.candidateProjectIds.length > 1
      ) {
        MicrosoftTeamsCardProject.drawCardsFor({
          turnContext: turnContext,
          projectId: projectId,
        });
      }

      if (isPersonal && projectId) {
        await MicrosoftTeamsHome.sendPersonalWelcome({
          turnContext: turnContext,
          projectId: projectId,
        });
        return;
      }

      const welcome: { card: JSONObject; summary: string } =
        await MicrosoftTeamsHome.getTeamWelcome({
          projectId: projectId,
          isConnected: Boolean(projectId || resolution?.isAmbiguous),
          isPersonal: isPersonal,
        });

      await turnContext.sendActivity({
        type: "message",
        attachments: [
          {
            contentType: "application/vnd.microsoft.card.adaptive",
            content: welcome.card,
          },
        ],
        summary: welcome.summary,
      });
      logger.debug("Welcome adaptive card sent successfully");
    } catch (error) {
      logger.error("Error sending welcome adaptive card: " + error);
    }
  }

  // Method to refresh teams list for a user
  @CaptureSpan()
  public static async refreshTeams(data: {
    projectId: ObjectID;
    // optional: prefer a user-scoped token when provided
    userId?: ObjectID;
    userAccessToken?: string;
  }): Promise<Record<string, { id: string; name: string }>> {
    logger.debug("=== refreshTeams called ===", {
      projectId: data.projectId?.toString(),
    });

    if (!data.projectId) {
      throw new BadDataException(
        "projectId is required to refresh Microsoft Teams teams",
      );
    }

    logger.debug(`Project ID: ${data.projectId.toString()}`);

    try {
      // Get project auth to get app access token
      const projectAuth: WorkspaceProjectAuthToken | null =
        await WorkspaceProjectAuthTokenService.getProjectAuth({
          projectId: data.projectId,
          workspaceType: WorkspaceType.MicrosoftTeams,
        });

      if (!projectAuth || !projectAuth.miscData) {
        throw new BadDataException(
          "Microsoft Teams integration not found for this project",
        );
      }

      const tenantId: string | undefined = projectAuth.workspaceProjectId;

      if (!tenantId) {
        throw new BadDataException(
          "Microsoft Teams tenant ID not found for this project",
        );
      }

      // Use app-scoped token to fetch user's teams
      let allTeams: Array<JSONObject> = [];

      try {
        // Fetch joined teams using app-scoped token
        if (data.userId) {
          logger.debug("Using app-scoped token to fetch joined teams for user");
          allTeams = await this.getUserJoinedTeams({
            userId: data.userId,
            projectId: data.projectId,
          });
        }
      } catch (err) {
        logger.warn(
          "Failed to fetch teams using app-scoped token, falling back to paginated fetch:",
        );
        logger.warn(err);
        allTeams = [];
      }

      // If we couldn't obtain teams via user token, fall back to app-scoped token + existing behavior
      if (!allTeams || allTeams.length === 0) {
        // Get a valid app access token
        const accessToken: string | null = await this.refreshAccessToken({
          projectId: data.projectId,
          tenantId,
        });

        if (!accessToken) {
          throw new BadDataException(
            "Could not obtain valid access token for Microsoft Teams",
          );
        }

        /*
         * Fetch all teams from Microsoft Graph API using app permissions
         * Handle pagination to get all teams
         */
        allTeams = [];
        let nextLink: string | null = MicrosoftTeamsHosts.getGraphUrl("/teams");
        let pageCount: number = 0;
        const MAX_PAGES: number = MICROSOFT_TEAMS_MAX_PAGES; // Prevent infinite loop

        while (nextLink) {
          pageCount++;
          if (pageCount > MAX_PAGES) {
            logger.error(
              `Maximum page limit (${MAX_PAGES}) reached while paginating teams. Breaking out to prevent infinite loop.`,
            );
            break;
          }
          logger.debug(`Fetching teams page ${pageCount}: ${nextLink}`);

          const teamsResponse: HTTPErrorResponse | HTTPResponse<JSONObject> =
            await API.get<JSONObject>({
              url: URL.fromString(nextLink),
              headers: {
                Authorization: `Bearer ${accessToken}`,
              },
            });

          if (teamsResponse instanceof HTTPErrorResponse) {
            logger.error("Error fetching teams from Microsoft Teams:", {
              projectId: data.projectId.toString(),
            });
            logger.error(teamsResponse);
            throw new BadDataException(
              "Failed to fetch teams from Microsoft Teams",
            );
          }

          const teams: Array<JSONObject> =
            (teamsResponse.data as any)["value"] || [];
          allTeams.push(...teams);

          // Check for next page
          nextLink = MicrosoftTeamsHosts.readGraphNextLink(teamsResponse.data);

          logger.debug(
            `Page ${pageCount}: Fetched ${teams.length} teams. Total so far: ${allTeams.length}`,
          );
        }
      }

      // Process teams
      const availableTeams: Record<string, { id: string; name: string }> =
        allTeams.reduce(
          (
            acc: Record<string, { id: string; name: string }>,
            t: JSONObject,
          ) => {
            const team: { id: string; name: string } = {
              id: t["id"] as string,
              name: (t["displayName"] as string) || "Unnamed Team",
            };
            /*
             * Keyed by id, not display name — Teams allows duplicate team
             * names, and keying by name silently collapsed them so only the
             * last one of each name was selectable.
             */
            acc[team.id] = team;
            return acc;
          },
          {} as Record<string, { id: string; name: string }>,
        );

      logger.debug(`Processed ${Object.keys(availableTeams).length} teams`);

      /*
       * Update project auth token with new teams. Re-read miscData first —
       * the snapshot from the start of this method is stale by the length
       * of the paginated Graph fetch, and writing it back verbatim would
       * erase concurrent updates (e.g. chats captured into availableChats
       * by bot install events, which cannot be re-derived).
       */
      let miscData: MicrosoftTeamsMiscData =
        (projectAuth.miscData as MicrosoftTeamsMiscData) || {};
      try {
        const latestProjectAuth: WorkspaceProjectAuthToken | null =
          await WorkspaceProjectAuthTokenService.getProjectAuth({
            projectId: data.projectId,
            workspaceType: WorkspaceType.MicrosoftTeams,
          });
        if (latestProjectAuth?.miscData) {
          miscData = latestProjectAuth.miscData as MicrosoftTeamsMiscData;
        }
      } catch (err) {
        logger.debug("Could not re-read miscData before teams refresh write");
        logger.debug(err);
      }
      miscData.availableTeams = availableTeams;
      miscData.tenantId = tenantId;

      await WorkspaceProjectAuthTokenService.updateOneById({
        id: projectAuth.id!,
        data: {
          miscData: miscData,
          workspaceProjectId: tenantId,
        },
        props: {
          isRoot: true,
        },
      });

      logger.debug("Updated project auth token with refreshed teams");

      return availableTeams;
    } catch (error) {
      logger.error("Error refreshing teams:", {
        projectId: data.projectId.toString(),
      });
      logger.error(error);
      throw error;
    }
  }

  // Method to get user's joined teams using app-scoped token
  @CaptureSpan()
  public static async getUserJoinedTeams(data: {
    userId: ObjectID;
    projectId: ObjectID;
  }): Promise<Array<JSONObject>> {
    logger.debug("=== getUserJoinedTeams called ===", {
      projectId: data.projectId.toString(),
      userId: data.userId.toString(),
    });
    logger.debug(`User ID: ${data.userId.toString()}`);
    logger.debug(`Project ID: ${data.projectId.toString()}`);

    try {
      // Fetch user email from UserService
      const user: User | null = await UserService.findOneById({
        id: data.userId,
        select: {
          email: true,
        },
        props: {
          isRoot: true,
        },
      });
      if (!user || !user.email) {
        logger.error("User or user email not found");
        throw new BadDataException(
          "User email not found for Microsoft Teams integration",
        );
      }
      const userEmail: string = user.email.toString();
      logger.debug(`Retrieved user email: ${userEmail}`);

      // Get a valid app access token (refreshed if needed)
      logger.debug("Refreshing app access token before fetching teams");
      const accessToken: string = await this.getValidAccessToken({
        authToken: "", // Not needed for app token refresh
        projectId: data.projectId,
      });
      logger.debug("App access token refreshed successfully");

      // Get user's teams using app-scoped token
      const teamsResponse: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.get<JSONObject>({
          url: URL.fromString(
            MicrosoftTeamsHosts.getGraphUrl(`/users/${userEmail}/joinedTeams`),
          ),
          headers: {
            Authorization: `Bearer ${accessToken}`,
          },
        });

      if (teamsResponse instanceof HTTPErrorResponse) {
        logger.error("Error getting teams:");
        logger.error(teamsResponse);
        throw teamsResponse;
      }

      const teamsData: JSONObject = teamsResponse.data;
      const teams: Array<JSONObject> =
        (teamsData["value"] as Array<JSONObject>) || [];

      logger.debug(`Fetched ${teams.length} joined teams`);

      return teams;
    } catch (error) {
      logger.error("Error getting user joined teams:", {
        projectId: data.projectId.toString(),
        userId: data.userId.toString(),
      });
      logger.error(error);
      throw error;
    }
  }

  @CaptureSpan()
  public static async getChannelMessages(params: {
    channelId: string;
    teamId: string;
    projectId: ObjectID;
    limit?: number;
    oldestTimestamp?: Date;
  }): Promise<
    Array<{
      messageId: string;
      text: string;
      userId?: string;
      username?: string;
      timestamp: Date;
      isBot: boolean;
    }>
  > {
    const messages: Array<{
      messageId: string;
      text: string;
      userId?: string;
      username?: string;
      timestamp: Date;
      isBot: boolean;
    }> = [];

    try {
      // Get valid access token
      const projectAuth: WorkspaceProjectAuthToken | null =
        await WorkspaceProjectAuthTokenService.getProjectAuth({
          projectId: params.projectId,
          workspaceType: WorkspaceType.MicrosoftTeams,
        });

      if (!projectAuth || !projectAuth.miscData) {
        logger.error("Microsoft Teams integration not found for this project");
        return messages;
      }

      const accessToken: string = await this.getValidAccessToken({
        authToken: projectAuth.authToken || "",
        projectId: params.projectId,
      });

      // Fetch messages from Microsoft Teams channel
      let nextLink: string | undefined = undefined;
      const maxMessages: number = params.limit || 1000;
      const maxPages: number = 10;
      let pageCount: number = 0;

      do {
        let requestUrl: string;

        if (nextLink) {
          requestUrl = nextLink;
        } else {
          requestUrl = MicrosoftTeamsHosts.getGraphUrl(
            `/teams/${params.teamId}/channels/${params.channelId}/messages`,
          );
          requestUrl += `?$top=${Math.min(50, maxMessages - messages.length)}`;
        }

        const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.get<JSONObject>({
            url: URL.fromString(requestUrl),
            headers: {
              Authorization: `Bearer ${accessToken}`,
              "Content-Type": "application/json",
            },
            options: {
              retries: 2,
              exponentialBackoff: true,
            },
          });

        if (response instanceof HTTPErrorResponse) {
          logger.error(
            "Error response from Microsoft Teams API for channel messages:",
          );
          logger.error(response);
          break;
        }

        const jsonData: JSONObject = response.jsonData as JSONObject;
        const teamsMessages: Array<JSONObject> =
          (jsonData["value"] as Array<JSONObject>) || [];

        for (const msg of teamsMessages) {
          // Skip system messages
          if (msg["messageType"] !== "message") {
            continue;
          }

          const body: JSONObject = msg["body"] as JSONObject;
          let text: string = (body?.["content"] as string) || "";

          // Teams message bodies are HTML.
          text = this.stripHtmlTags(text).trim();

          // Skip empty messages
          if (!text) {
            continue;
          }

          const from: JSONObject = msg["from"] as JSONObject;
          const user: JSONObject = from?.["user"] as JSONObject;
          const isBot: boolean = Boolean(from?.["application"]);

          const createdDateTime: string = msg["createdDateTime"] as string;
          const timestamp: Date = createdDateTime
            ? new Date(createdDateTime)
            : new Date();

          // Check if message is older than the oldest timestamp filter
          if (params.oldestTimestamp && timestamp < params.oldestTimestamp) {
            continue;
          }

          messages.push({
            messageId: msg["id"] as string,
            text: text,
            userId: user?.["id"] as string,
            username: user?.["displayName"] as string,
            timestamp: timestamp,
            isBot: isBot,
          });
        }

        nextLink = MicrosoftTeamsHosts.readGraphNextLink(jsonData) || undefined;
        pageCount++;
      } while (
        nextLink &&
        messages.length < maxMessages &&
        pageCount < maxPages
      );

      logger.debug(
        `Retrieved ${messages.length} messages from Microsoft Teams channel ${params.channelId}`,
      );

      // Sort by timestamp (oldest first)
      messages.sort(
        (a: WorkspaceChannelMessage, b: WorkspaceChannelMessage) => {
          return a.timestamp.getTime() - b.timestamp.getTime();
        },
      );
    } catch (error) {
      logger.error(`Error fetching Microsoft Teams channel messages: ${error}`);
    }

    return messages;
  }
}
