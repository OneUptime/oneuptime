import OpenStackCloud from "./OpenStackCloud";
import Project from "./Project";
import User from "./User";
import StatusPage from "./StatusPage";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import URL from "../../Types/API/URL";
import Email from "../../Types/Email";
import { OpenStackProjectPageRow } from "../../Types/OpenStack/OpenStackStatusPagePlan";

/*
 * Who is told when a part affecting one OpenStack project is in an incident or planned maintenance: one
 * email address or webhook an operator configured for that project, or the private status page they made
 * for it. Off when made, and turned on only after a preview of who it tells (OpenStackProjectNotice in
 * Types, which says who is told).
 */

const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadOpenStackCloud,
];

const webhookReadPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.ReadOpenStackCloud,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.CreateOpenStackCloud,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.EditOpenStackCloud,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.DeleteOpenStackCloud,
];

@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@OwnedThrough("openStackCloudId", OpenStackCloud)
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/openstack-project-notice"))
@TableMetadata({
  tableName: "OpenStackProjectNotice",
  singularName: "OpenStack Project Notice",
  pluralName: "OpenStack Project Notices",
  icon: IconProp.Notification,
  tableDescription:
    "An email address, webhook or private status page told when a part affecting one OpenStack project is in an incident or planned maintenance. Off until an operator has seen who it tells.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
export default class OpenStackProjectNotice extends BaseModel {
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the OneUptime project this notice belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the OneUptime project this notice belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "openStackCloudId",
    type: TableColumnType.Entity,
    modelType: OpenStackCloud,
    title: "OpenStack Cloud",
    description: "The cloud this notice is about.",
  })
  public openStackCloud?: OpenStackCloud = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "OpenStack Cloud ID",
    description: "ID of the cloud this notice is about.",
  })
  public openStackCloudId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "OpenStack Project",
    description:
      "The Keystone ID of the project this recipient is told about. Set when the notice is made and never changed: a new project is a new notice, which has its own preview.",
  })
  public openStackProjectId?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Email,
    title: "Email",
    description:
      "Who is told by email. A notice has an email or a webhook, and changing either turns it off until an operator has seen the preview again.",
    example: "ops@example.com",
  })
  public email?: Email = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: webhookReadPermissions,
    update: updatePermissions,
  })
  /*
   * A webhook's address is a credential: whoever holds it posts to the
   * endpoint as OneUptime. Kept encrypted at rest (`encrypted: true`), the
   * address the column's transformer writes, decrypted before it reads it
   * (EncryptedColumnValue); still read by who reads it today. The
   * EncryptWebhookAddresses data migration encrypts the addresses stored
   * before. Text, which a ciphertext fits.
   */
  @TableColumn({
    secret: true,
    encrypted: true,
    required: false,
    type: TableColumnType.LongURL,
    title: "Webhook",
    description:
      "The address told by a POST of JSON. A notice has an email or a webhook, and changing either turns it off until an operator has seen the preview again. Kept encrypted at rest.",
    example: "https://example.com/openstack-notices",
  })
  public webhookUrl?: URL = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "statusPageId",
    type: TableColumnType.Entity,
    modelType: StatusPage,
    title: "Status Page",
    description:
      "The private status page this project reads, when that is who this tells.",
  })
  public statusPage?: StatusPage = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Status Page ID",
    description:
      "ID of the private status page this project reads, when that is who this tells.",
  })
  public statusPageId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Status Page Rows",
    description:
      "Which monitor is which row of the private status page, by region and service. Used by OneUptime only.",
  })
  public statusPageRows?: Array<OpenStackProjectPageRow> = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Is On",
    description:
      "Whether this recipient is told. Always off when made, and only ever turned on by the route that holds the preview an operator was shown.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Preview Seen At",
    description: "When an operator turned this on, having seen who it tells.",
  })
  public previewSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Preview Seen By User ID",
    description: "Who turned this on, having seen who it tells.",
  })
  public previewSeenByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * "webhook:<address>" for a notice that posts to a webhook: a copy of the
   * address, so kept encrypted at rest beside it (`encrypted: true`). Text,
   * which a ciphertext fits - and which a long address or email fits too: a
   * notice whose address with its "webhook:" ran past 100 characters could
   * not be turned on.
   */
  @TableColumn({
    required: false,
    encrypted: true,
    type: TableColumnType.VeryLongText,
    title: "Previewed Recipient",
    description:
      "The recipient the preview was of. A notice sends only while this is still who it tells. Used by OneUptime only. Kept encrypted at rest.",
  })
  public previewedRecipient?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    secret: true,
    title: "Preview Token",
    description:
      "Given with a preview and handed back to turn the notice on, so nothing can be turned on without one having been asked for. Used by OneUptime only.",
  })
  public previewToken?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description: "Relation to the user who made this notice.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description: "ID of the user who made this notice.",
  })
  public createdByUserId?: ObjectID = undefined;
}
