import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import CurrentUserCanAccessRecordBy from "../../Types/Database/CurrentUserCanAccessRecordBy";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";

export interface MiscData {
  [key: string]: any;
}

export interface SlackMiscData extends MiscData {
  userId: string;
}

/*
 * Which Slack or Microsoft Teams account is which OneUptime member in a
 * project. A button, a command or a reaction in the chat acts as the member
 * its account is connected to, with that member's permissions, and the
 * member's direct messages, channel invitations and Slack or Microsoft Teams
 * notification method go to the account.
 *
 * So a row says that the member signed in to the chat as that account: only
 * the sign-ins write it (the Slack install and sign-in callbacks, the
 * Microsoft Teams sign-in callback - WorkspaceUserAuthTokenService
 * .refreshAuthToken, as OneUptime), each after the chat confirmed the account.
 * Nobody creates or changes one through the API, not even for themselves:
 * a row typed in there would connect an account its writer never signed in
 * to. A member reads and disconnects their own.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [Permission.CurrentUser],
  delete: [Permission.CurrentUser],
  update: [],
})
@CrudApiEndpoint(new Route("/workspace-user-auth-token"))
@TableMetadata({
  tableName: "WorkspaceUserAuthToken",
  singularName: "Workspace User Auth Token",
  pluralName: "Workspace User Auth Tokens",
  icon: IconProp.Lock,
  tableDescription: "Third Party Auth Token for the User",
})
@CurrentUserCanAccessRecordBy("userId")
class WorkspaceUserAuthToken extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * The member's own token in the chat, from their sign-in: with it, anyone
   * acts in Slack or Microsoft Teams as that member. Server-only (read: [])
   * and kept encrypted at rest (`encrypted: true`), as the project's bot
   * token is (WorkspaceProjectAuthToken.authToken): DatabaseService encrypts
   * it on every write and decrypts it on every read, and the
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
  public authToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    title: "User ID in Service",
    description: "User ID in the Workspace",
    required: true,
    unique: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
  })
  public workspaceUserId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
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
  public workspaceType?: WorkspaceType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    title: "Misc Data",
    required: true,
    unique: false,
    type: TableColumnType.JSON,
    canReadOnRelationQuery: true,
  })
  public miscData?: MiscData = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "Relation to User who this email belongs to",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "User ID",
    description: "User ID who this email belongs to",
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;
}

export default WorkspaceUserAuthToken;
