import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import Permission from "../../Types/Permission";

export interface MiscData {
  [key: string]: any;
}

export interface MicrosoftTeamsTeam {
  id: string;
  name: string;
}

export type MicrosoftTeamsChatType = "personal" | "groupChat";

export interface MicrosoftTeamsChat {
  id: string; // Teams conversation id (e.g. 19:...@thread.v2)
  name: string;
  chatType: MicrosoftTeamsChatType;
  serviceUrl?: string | undefined; // Bot Framework service URL captured when the bot was added.
  addedAt?: string | undefined;
  /*
   * Microsoft Entra object ids of the human members, captured from the chat
   * roster. What lets a personal chat be matched back to the OneUptime user
   * it belongs to (WorkspaceUserAuthToken.workspaceUserId is the same id), so
   * user direct-message notifications can reuse the existing chat instead of
   * creating a new conversation. Absent on records captured before this
   * shipped.
   */
  memberAadObjectIds?: Array<string> | undefined;
  /*
   * The chat's name in Teams (Graph's "topic"), as last read. `name` is built
   * from it; it is kept separately so a lookup that fails later can keep the
   * chat's real name instead of falling back to member names. Absent when the
   * chat has no name, or its name has never been readable.
   */
  topic?: string | undefined;
  /*
   * The first few human members' display names — only what a chat named
   * after its members shows — and how many members have a name. Kept so the
   * name can be rebuilt when a group chat's Teams name is removed, without a
   * roster call. miscData is readable by every project Viewer, so the full
   * roster is deliberately not stored. Absent on records captured before this
   * shipped (a group chat without memberCount is re-captured once).
   */
  memberNames?: Array<string> | undefined;
  memberCount?: number | undefined;
}

/*
 * A team the OneUptime app has actually been installed into, captured from the
 * bot's install / conversationUpdate events.
 *
 * Graph can list every team in the tenant with app-only permissions, but the
 * Bot Framework will only accept a proactive post into a team the app is a
 * roster member of. Listing a team is therefore NOT evidence that we can post
 * to it — this record is, which is why channel sends check it before calling
 * the Bot Framework.
 *
 * A Teams team has TWO ids and they are not interchangeable. Bot activities
 * carry the thread id (channelData.team.id, "19:...@thread.tacv2"); Graph — and
 * therefore every team picker, notification rule and channel URL in OneUptime —
 * uses the AAD group id (a GUID, channelData.team.aadGroupId). Records used to
 * be keyed by the thread id and looked up by the group id, so the lookup could
 * never hit. Both are stored explicitly now so neither side has to guess which
 * one it holds.
 */
export interface MicrosoftTeamsInstalledTeam {
  /*
   * Map key. The Graph team id when we could resolve it, otherwise the Teams
   * thread id — a record written before this shipped, or one whose group id
   * could not be resolved, keeps the thread id here so uninstall still matches.
   * Read it through MicrosoftTeamsUtil.indexInstalledTeamsByGraphTeamId rather
   * than assuming which id space it is in.
   */
  id: string;
  graphTeamId?: string | undefined; // AAD group id — what Graph and notification rules use. Absent on unresolved records.
  teamsThreadId?: string | undefined; // channelData.team.id ("19:...@thread.tacv2") — what bot activities carry.
  name?: string | undefined;
  serviceUrl?: string | undefined; // Bot Framework service URL captured on install. Required for GCC/DoD.
  addedAt?: string | undefined;
}

export interface SlackChannelCacheEntry {
  id: string;
  name: string;
  lastUpdated: string;
  /*
   * A project connected to a whole Slack Enterprise organization: the
   * workspace (T...) the channel is in. A workspace's channels have none.
   */
  teamId?: string | undefined;
}

// Keyed by the lower-cased channel name.
export interface SlackChannelCache {
  [channelName: string]: SlackChannelCacheEntry;
}

// A workspace of a Slack Enterprise organization (Enterprise Grid).
export interface SlackOrganizationWorkspace {
  // Slack's team id: T...
  id: string;
  name: string;
}

/*
 * A project's Slack connection. Most are to one workspace: teamId and
 * teamName are the workspace's, as is the row's workspaceProjectId. A Slack
 * Enterprise organization can instead install OneUptime for the whole
 * organization (isEnterpriseInstall): then teamId, teamName and
 * workspaceProjectId are the organization's (E...), and the workspaces it
 * was added to are read from Slack (SlackOrganization). Nothing here is a
 * credential: the bot token is the row's server-only authToken.
 */
export interface SlackMiscData extends MiscData {
  teamId: string;
  teamName: string;
  botUserId: string;
  channelCache?: SlackChannelCache;
  // Installed for the whole Slack Enterprise organization, not one workspace.
  isEnterpriseInstall?: boolean | undefined;
  /*
   * The Enterprise organization the installation is for, or the workspace
   * it is in is part of - set by installs since organizations were
   * supported; an older connection to a workspace has none.
   */
  enterpriseId?: string | undefined;
  enterpriseName?: string | undefined;
  /*
   * A whole organization's installation: the workspaces OneUptime has been
   * added to, as Slack last listed them (auth.teams.list), and when.
   */
  workspaces?: Array<SlackOrganizationWorkspace> | undefined;
  workspacesReadAt?: string | undefined;
  /*
   * A whole organization's installation: the workspace channels are created
   * in, and looked for first, when a rule names none.
   */
  defaultWorkspaceId?: string | undefined;
  /*
   * A whole organization's installation: the workspaces Slack listed once
   * and lists no more - OneUptime was removed from them - by the names they
   * had, the latest first, so a rule that still picks one can say which.
   */
  removedWorkspaces?: Array<SlackOrganizationWorkspace> | undefined;
}

/*
 * The Microsoft Graph app token is NOT part of this. It is the row's
 * `authToken`, with its expiry in `authTokenExpiresAt` — both server-only
 * columns. miscData is readable by every project Viewer, so it must never
 * hold a credential.
 */
export interface MicrosoftTeamsMiscData extends MiscData {
  tenantId: string;
  /*
   * The organization the tenant is, as Microsoft Graph named it when admin
   * consent was granted (MicrosoftTeamsOrganization): its display name
   * ("Contoso") and its default domain ("contoso.onmicrosoft.com"). The
   * settings page names the organization with them, so people know whose
   * account to sign in with. A connection made before they were kept, or
   * whose organization Graph did not name, has neither: the page names it
   * by its tenant id.
   */
  organizationName?: string | undefined;
  organizationDomain?: string | undefined;
  teamId: string;
  teamName: string;
  botId: string;
  adminConsentGranted?: boolean;
  adminConsentGrantedAt?: string;
  adminConsentGrantedBy?: string;
  availableTeams?: Record<string, MicrosoftTeamsTeam>; // keyed by team id. Every team Graph can see in the tenant.
  availableChats?: Record<string, MicrosoftTeamsChat>; // keyed by chat id. Chats the OneUptime app has been added to.
  installedTeams?: Record<string, MicrosoftTeamsInstalledTeam>; // keyed by MicrosoftTeamsInstalledTeam.id — see that type, the key is not always a Graph team id.
}

// A team of a Mattermost server, as the server lists it.
export interface MattermostConnectionTeam {
  id: string;
  // Its name in URLs: chat.example.com/<name>.
  name: string;
  displayName: string;
}

/*
 * A project's Mattermost connection: the server it is on, the bot account it
 * posts as, and the teams of that server OneUptime posts in. The bot's
 * access token is NOT part of this - it is the row's server-only
 * `authToken`. miscData is readable by every project Viewer, so it holds
 * nothing that would let anyone act as the bot.
 *
 * teamId, teamName and teamDisplayName are the default team: the team the
 * project was connected to, until a member makes another one the default. A
 * notification rule that names no team posts there. `teams` are every team
 * the bot is a member of, as the server last listed them, and a rule may
 * name any of them (MattermostTeams). A connection made before teams were
 * listed has none: its one team is the default.
 */
export interface MattermostMiscData extends MiscData {
  // The server's address, as OneUptime calls it: https://chat.example.com, with no trailing slash.
  serverUrl: string;
  teamId: string;
  // The team's name in its URLs: chat.example.com/<teamName>.
  teamName: string;
  teamDisplayName: string;
  botUserId: string;
  botUsername: string;
  teams?: Array<MattermostConnectionTeam> | undefined;
  // When the server last listed `teams`.
  teamsReadAt?: string | undefined;
  /*
   * The teams the server listed the bot in once and lists no more - the bot
   * was taken out of them - by the names they had, the latest first, so a
   * rule that still names one can say which (MattermostTeams).
   */
  removedTeams?: Array<MattermostConnectionTeam> | undefined;
}

export type MatrixRoomVisibility = "private" | "public";

/*
 * A project's Matrix connection: the homeserver it talks to, the bot user it
 * posts as, default visibility for auto-created war rooms, an optional web
 * client base URL (for example Element, Tchap, or BwMessenger), and whether
 * an Appservice HS token is configured for inbound commands. The bot's access
 * token and Appservice HS token are NOT part of this - they live only in the
 * server-only encrypted `authToken` column. miscData is readable by every
 * project Viewer, so it never holds credentials.
 */
export interface MatrixMiscData extends MiscData {
  // The homeserver's base URL, with no trailing slash: https://matrix.internal.gov
  homeserverUrl: string;
  // The bot's full Matrix user ID: @oneuptime:internal.gov
  botUserId: string;
  botDisplayName?: string | undefined;
  defaultRoomVisibility?: MatrixRoomVisibility | undefined;
  // Optional web client base URL (e.g., https://element.internal.gov) for room deep links.
  webClientUrl?: string | undefined;
  appserviceConfigured?: boolean | undefined;
}

export type WorkspaceMiscData =
  | SlackMiscData
  | MicrosoftTeamsMiscData
  | MattermostMiscData
  | MatrixMiscData;

/*
 * Keys that older releases wrote into miscData and that must never be served
 * from it again. They held the tenant's live Microsoft Graph app token, and
 * miscData is readable by every project Viewer. The token now lives only in
 * the server-only `authToken` / `authTokenExpiresAt` columns; the service
 * strips these on every read in case a row still carries them.
 */
export const LegacyServerOnlyMiscDataKeys: ReadonlyArray<string> = [
  "appAccessToken",
  "appAccessTokenExpiresAt",
  "lastAppTokenIssuedAt",
];

/*
 * This row is the binding everything downstream trusts: which Slack workspace
 * or Microsoft 365 tenant a project's bot token belongs to. For Teams the
 * server even mints a fresh Graph app token for whatever tenant
 * `workspaceProjectId` names. So it is created only by the Slack / Microsoft
 * Teams connect flows, which prove the workspace or tenant before writing it
 * (see WorkspaceOAuthState), and never through the CRUD API — where it could
 * name any tenant at all.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
  ],
  delete: [Permission.ProjectOwner, Permission.ProjectAdmin],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
  ],
})
@CrudApiEndpoint(new Route("/workspace-project-auth-token"))
@Entity({
  name: "WorkspaceProjectAuthToken",
})
@TableMetadata({
  tableName: "WorkspaceProjectAuthToken",
  singularName: "Workspace Project Auth Token",
  pluralName: "Workspace Project Auth Tokens",
  icon: IconProp.Lock,
  tableDescription: "Third Party Auth Token for the Project",
})
class WorkspaceProjectAuthToken extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [],
    update: [],
  })
  /*
   * The project's bot credential in the chat: the Slack bot token, the
   * tenant's Microsoft Graph app token, or the Mattermost bot's access
   * token with the server and team it works in (MattermostConnection). With
   * it, anyone posts and reads as OneUptime's bot in the project's
   * workspace. Server-only: nobody reads it through the API (read: []), and
   * it is kept encrypted at rest (`encrypted: true`) - DatabaseService
   * encrypts it on every write and decrypts it on every read, so every
   * sender gets the token as the connect flow stored it. The
   * EncryptProjectCredentials data migration encrypts the tokens stored
   * before. Never read through a relation (EncryptedColumnsStayOffRelations):
   * no model names this one.
   */
  @TableColumn({
    secret: true,
    encrypted: true,
    title: "Auth Token",
    required: true,
    unique: false,
    type: TableColumnType.VeryLongText,
  })
  @Column({
    type: ColumnType.VeryLongText,
    unique: false,
    nullable: false,
  })
  public authToken?: string = undefined;

  /*
   * When `authToken` stops working, for workspaces whose token expires. For
   * Microsoft Teams `authToken` is the tenant's Graph app token and this is
   * when the server has to mint a new one. Null when the expiry is unknown,
   * which the Teams path treats as "refresh now".
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    title: "Auth Token Expires At",
    description: "When the auth token expires, if it expires.",
    required: false,
    type: TableColumnType.Date,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public authTokenExpiresAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [],
  })
  @TableColumn({
    title: "Workspace Type",
    description: "Type of Workspace - slack, microsoft teams etc.",
    required: true,
    unique: false,
    type: TableColumnType.LongText,
    allowedValues: Object.values(WorkspaceType),
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    unique: false,
    nullable: false,
  })
  public workspaceType?: WorkspaceType = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    // Repointing a connection to another workspace or tenant is server-only; see the table comment.
    update: [],
  })
  @TableColumn({
    title: "Project ID in Workspace",
    required: true,
    unique: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    unique: false,
    nullable: false,
  })
  public workspaceProjectId?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    /*
     * Server-only. For Microsoft Teams this holds values the server trusts:
     * the Bot Framework service URLs proactive sends go to (with the bot's
     * token attached), the tenant and its consent state.
     * The Slack channel cache, the only part the dashboard edits, is saved
     * through PUT /slack/channel-cache, which writes nothing else.
     */
    update: [],
  })
  /*
   * Readable by every project Viewer, so it must never hold a credential.
   * Tokens go in `authToken` / `authTokenExpiresAt`, which are server-only.
   */
  @TableColumn({
    title: "Misc Data",
    required: true,
    unique: false,
    type: TableColumnType.JSON,
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.JSON,
    unique: false,
    nullable: false,
  })
  public miscData?: MiscData = undefined;

  /*
   * Since when the workspace has refused every post OneUptime makes with
   * this connection (#12939): Slack answered token_revoked, the app was
   * uninstalled, Microsoft Teams answered 401. Written by OneUptime as it
   * posts, or at once when Slack says the app was uninstalled; the next
   * post that goes out, or connecting again, clears it. Read by everyone
   * who reads the connection: the project's Slack and Microsoft Teams
   * pages say "Not working since".
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Broken Since",
    description:
      "Since when the workspace has refused every post OneUptime makes with this connection, for example because the app was uninstalled or its token revoked. Empty while the connection works. Written by OneUptime; connecting again clears it.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public brokenSince?: Date = undefined;

  // What the workspace said when it refused, in its own words: "token_revoked".
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.LongText,
    title: "Broken Reason",
    description:
      "What the workspace answered when it refused OneUptime's posts, in its own words, for example token_revoked. Empty while the connection works.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public brokenReason?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}

export default WorkspaceProjectAuthToken;
