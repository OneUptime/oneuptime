import CloudAccount from "./CloudAccount";
import CloudResource from "./CloudResource";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * A new cloud resource found without a required tag (#11012): which tags
 * it lacks and the value OneUptime suggests for each, who created it (the
 * caller its account's change log names, and the OneUptime user that is,
 * when one is), when it was found, when the people were told, and when it
 * carried every required tag again.
 *
 * One row a resource: a resource is new once. Written only by the watcher
 * (CloudTagWatcher); people read it on Cloud > Tags and an account's Tags.
 */

const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadCloudResource,
];

@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/cloud-tag-finding"))
@TableMetadata({
  tableName: "CloudTagFinding",
  singularName: "New Resource Without Required Tags",
  pluralName: "New Resources Without Required Tags",
  icon: IconProp.Tag,
  tableDescription:
    "New cloud resources found without a required tag: which tags each lacks, the value OneUptime suggests, who created it and when they were told.",
})
@TableAccessControl({
  create: [],
  read: readPermissions,
  delete: [],
  update: [],
})
/*
 * Deleting a user takes them off the findings that name them as the
 * resource's creator (ON DELETE SET NULL), so they are not told of them, and
 * the database finds those by this: without an index it read every finding,
 * inside the delete (#12212). Partial, so a finding whose creator is no
 * member costs no entry.
 */
export default class CloudTagFinding extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: readPermissions,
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
    read: readPermissions,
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
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "cloudResourceId",
    type: TableColumnType.Entity,
    modelType: CloudResource,
    title: "Cloud Resource",
    description: "The new resource.",
  })
  public cloudResource?: CloudResource = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Cloud Resource ID",
    description: "ID of the new resource.",
  })
  public cloudResourceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "cloudAccountId",
    type: TableColumnType.Entity,
    modelType: CloudAccount,
    title: "Cloud Account",
    description: "The account the resource is in.",
  })
  public cloudAccount?: CloudAccount = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Cloud Account ID",
    description: "ID of the account the resource is in.",
  })
  public cloudAccountId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Missing Tags",
    description:
      "Each required tag the resource lacks or carries a value not allowed for, with the value OneUptime suggests and where it comes from.",
  })
  public missingTags?: JSONArray = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Created By (Cloud)",
    description:
      "Who created the resource, as its account's change log names the caller: an IAM user or role, an Azure caller, a Google principal.",
  })
  public creatorActor?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "creatorUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By",
    description:
      "The member of the project who created the resource, when its change log names one by their email.",
  })
  public creatorUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Created By ID",
    description:
      "ID of the member of the project who created the resource, when its change log names one.",
  })
  public creatorUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Found At",
    description: "When OneUptime found the resource without its tags.",
  })
  public foundAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "People Told At",
    description:
      "When the people who are told were emailed about it. Empty: not yet.",
  })
  public notifiedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Tagged At",
    description:
      "When the resource was found carrying every required tag, or gone. Empty: it still lacks one.",
  })
  public resolvedAt?: Date = undefined;
}
