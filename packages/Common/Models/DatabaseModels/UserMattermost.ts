import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import AllowAccessIfSubscriptionIsUnpaid from "../../Types/Database/AccessControl/AllowAccessIfSubscriptionIsUnpaid";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnerOnlyColumn from "../../Types/Database/AccessControl/OwnerOnlyColumn";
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

/*
 * `read` names Permission.CurrentUser and nothing else, exactly like the other
 * notification-method models (UserTelegram has the full essay). That single
 * entry is what keeps every row owner-only: row scoping comes from the TABLE
 * list alone, and widening it would expose the Mattermost account id every
 * project member's pages are delivered to. Do not add administrator permissions
 * here - OnCallReadinessService returns the masked, admin-sanctioned view
 * instead.
 *
 * Unlike Telegram/SMS/WhatsApp there is no verification code: a row is only
 * ever created from an existing workspace link (WorkspaceUserAuthToken), which
 * only the one-use sign-in link Mattermost's direct message carries writes
 * (MattermostAPI), so creation IS verification. UserMattermostService enforces
 * that and stamps the Mattermost identifiers server-side.
 */
@TenantColumn("projectId")
@AllowAccessIfSubscriptionIsUnpaid()
@TableAccessControl({
  create: [Permission.CurrentUser],
  read: [Permission.CurrentUser],
  delete: [Permission.CurrentUser],
  update: [Permission.CurrentUser],
})
@CrudApiEndpoint(new Route("/user-mattermost"))
@TableMetadata({
  tableName: "UserMattermost",
  singularName: "Mattermost Account",
  pluralName: "Mattermost Accounts",
  icon: IconProp.Mattermost,
  tableDescription: "Mattermost accounts used for Mattermost notifications.",
})
@CurrentUserCanAccessRecordBy("userId")
class UserMattermost extends BaseModel {
  @ColumnAccessControl({
    create: [Permission.CurrentUser],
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
    create: [Permission.CurrentUser],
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
    /*
     * CurrentUser here does NOT mean the client may choose the value: the
     * service hook refuses any non-root payload that carries these columns
     * and then stamps them itself, and hooks run BEFORE the column
     * permission check (DatabaseService.create). The entry exists because
     * that same check runs on the STAMPED data - with an empty list the
     * server's own write is refused and no user can add this method at all.
     * Same shape as UserWebAuthn's server-stamped isVerified.
     */
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  /*
   * The Mattermost account id the project's bot delivers direct messages to.
   * Holding it is enough to address bot messages at that person, so it is a
   * delivery target and not a label. Captured server-side from the user's own
   * WorkspaceUserAuthToken - never writable by the client.
   */
  @OwnerOnlyColumn()
  @TableColumn({
    title: "Mattermost User ID",
    required: false,
    unique: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    description:
      "Mattermost account ID captured from your connected Mattermost account. Populated automatically.",
  })
  public mattermostUserId?: string = undefined;

  @ColumnAccessControl({
    /*
     * CurrentUser here does NOT mean the client may choose the value: the
     * service hook refuses any non-root payload that carries these columns
     * and then stamps them itself, and hooks run BEFORE the column
     * permission check (DatabaseService.create). The entry exists because
     * that same check runs on the STAMPED data - with an empty list the
     * server's own write is refused and no user can add this method at all.
     * Same shape as UserWebAuthn's server-stamped isVerified.
     */
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  /*
   * The person's Mattermost username at the time the account was connected.
   * Only a label for the row, but it is still their identity in an outside
   * workspace, so it stays owner-only like the Telegram handle.
   */
  @OwnerOnlyColumn()
  @TableColumn({
    title: "Mattermost Username",
    required: false,
    unique: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    description:
      "Mattermost username captured from your connected Mattermost account. Populated automatically.",
  })
  public mattermostUserName?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "Relation to User who this Mattermost account belongs to",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "User ID",
    description: "User ID who this Mattermost account belongs to",
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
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
    create: [Permission.CurrentUser],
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

  @ColumnAccessControl({
    /*
     * CurrentUser here does NOT mean the client may choose the value: the
     * service hook refuses any non-root payload that carries these columns
     * and then stamps them itself, and hooks run BEFORE the column
     * permission check (DatabaseService.create). The entry exists because
     * that same check runs on the STAMPED data - with an empty list the
     * server's own write is refused and no user can add this method at all.
     * Same shape as UserWebAuthn's server-stamped isVerified.
     */
    create: [Permission.CurrentUser],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    title: "Is Verified",
    description: "Is this Mattermost account verified?",
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    defaultValue: false,
  })
  public isVerified?: boolean = undefined;
}

export default UserMattermost;
