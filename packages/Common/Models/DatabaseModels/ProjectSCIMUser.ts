import Project from "./Project";
import ProjectSCIM from "./ProjectSCIM";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";

/*
 * "This project SCIM connection has provisioned this account, and this is the
 * user its identity provider has on record."
 *
 * A SCIM user is the identity provider's record of a person, and it outlives
 * the person's access: an identity provider deactivates a user (`active`
 * false) and expects to find them again, inactive, when it looks them up -
 * Okta to reactivate them, Microsoft Entra ID's gallery validation to check
 * the deactivation. OneUptime's access is team membership, which a
 * deactivation takes away, so the record has to be kept apart from it: one
 * row per connection and account, with what the identity provider last sent
 * - its userName, externalId, names and emails - and whether it has the
 * person active.
 *
 * What the identity provider sent is what the SCIM user answers with. The
 * OneUptime account itself changes only as ProjectSCIMAccountPolicy allows:
 * on the hosted service SCIM never changes an account's sign-in address, so
 * a new userName or email is kept here and not applied to the account.
 *
 * A row goes when the identity provider deletes the user, and with its
 * connection, project or account. Internal and root-only: there is no CRUD
 * API.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "ProjectSCIMUser",
  singularName: "SCIM User",
  pluralName: "SCIM Users",
  icon: IconProp.User,
  tableDescription:
    "A user a project's SCIM connection provisioned: whether the identity provider has them active, and what it sent for them.",
})
export default class ProjectSCIMUser extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "The project the connection belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Project ID",
    description: "ID of the project the connection belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectScimId",
    type: TableColumnType.Entity,
    modelType: ProjectSCIM,
    title: "SCIM Connection",
    description: "The connection that provisioned the user.",
  })
  public projectScim?: ProjectSCIM = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "SCIM Connection ID",
    description: "ID of the connection that provisioned the user.",
  })
  public projectScimId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "The OneUptime account the SCIM user is.",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "User ID",
    description: "ID of the OneUptime account the SCIM user is.",
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    title: "Active",
    description:
      "Whether the identity provider has the user active (SCIM's active attribute).",
  })
  public isActive?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "User Name",
    description:
      "The userName the identity provider sent, as it sent it. Usually the account's email address.",
  })
  public userName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "External ID",
    description:
      "The identity provider's own id for the user (SCIM's externalId), as it sent it.",
  })
  public externalId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "SCIM Attributes",
    description:
      "The rest of what the identity provider last sent for the user: displayName, name and emails.",
  })
  public scimAttributes?: JSONObject = undefined;
}
