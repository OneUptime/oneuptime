import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import AlertSeverity from "./AlertSeverity";
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import OpenStackCloud from "./OpenStackCloud";
import Project from "./Project";
import User from "./User";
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
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * What one OpenStack project may come to in a month, or a whole cloud with no project named, in the
 * currency of the cloud's prices. The same pattern as a connected cloud's budget (CloudBudget): the
 * first time in a month the estimate passes each threshold, and when the month is on course to pass
 * it, an alert is raised, and the next month starts again from nothing with last month's resolved.
 * Checked every time a cloud's usage is read (OpenStackBudgetEvaluator).
 *
 * This watches estimates. It doesn't stop anything and it isn't anyone's bill.
 */

// Postgres answers a decimal as text: read it back as the number it is.

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.CreateOpenStackCloud,
];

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
@CrudApiEndpoint(new Route("/openstack-budget"))
@TableMetadata({
  tableName: "OpenStackBudget",
  singularName: "OpenStack Budget",
  pluralName: "OpenStack Budgets",
  icon: IconProp.Wallet,
  tableDescription:
    "What an OpenStack project may come to in a month, at the cloud's own prices. OneUptime alerts the first time in a month the estimate passes each threshold, and when the month is on course to pass the budget.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
export default class OpenStackBudget extends BaseModel {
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
    description: "Relation to the OneUptime project this budget belongs to.",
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
    description: "ID of the OneUptime project this budget belongs to.",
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
    description: "The cloud this budget watches.",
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
    description: "ID of the cloud this budget watches.",
  })
  public openStackCloudId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "OpenStack Project",
    description:
      "The Keystone id of the project the budget is for. Empty: the whole cloud.",
  })
  public openStackProjectId?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "What the budget is called.",
    example: "Payments team",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Is Enabled",
    description: "Whether the budget is watched and raises alerts.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Monthly Amount",
    description:
      "What the estimate may come to in a calendar month (UTC), in the currency of the cloud's prices.",
    example: "500",
  })
  public monthlyAmount?: number = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Alert At",
    description:
      "The shares of the budget, in percent, an alert is raised at, comma separated: the first time in a month the estimate passes each.",
    defaultValue: "80,100",
    isDefaultValueColumn: true,
    example: "80,100",
  })
  public alertThresholds?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Alert When On Course To Pass",
    description:
      "Also alert when the month is on course to pass the budget, if what's held now is held until it ends.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public alertOnProjection?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "alertSeverityId",
    type: TableColumnType.Entity,
    modelType: AlertSeverity,
    title: "Alert Severity",
    description: "The severity of the alerts the budget raises.",
  })
  public alertSeverity?: AlertSeverity = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Alert Severity ID",
    description:
      "ID of the severity of the alerts the budget raises. Empty: the project's least severe.",
  })
  public alertSeverityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: OnCallDutyPolicy,
    title: "On-Call Policies",
    description: "The on-call policies the budget's alerts page.",
  })
  public onCallDutyPolicies?: Array<OnCallDutyPolicy> = undefined;

  /*
   * What the worker last found, for the budget's row: this month's estimate so far and where it's
   * heading, and when. Empty while nothing has a price, because then there's nothing to compare.
   */
  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Spent This Month",
    description: "This month's estimate so far, when last checked.",
  })
  public spentThisMonth?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Projected This Month",
    description: "What this month is on course to come to, when last checked.",
  })
  public projectedThisMonth?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Last Checked At",
    description: "When the budget was last compared with the estimate.",
  })
  public lastCheckedAt?: Date = undefined;

  /*
   * This month's alerts, so each threshold alerts once a month: which month, the thresholds passed
   * and whether the projection passed, and the alerts raised. Server only.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Alert State",
    description:
      "Which of this month's alerts the budget raised. Used by OneUptime only.",
  })
  public alertState?: JSONObject = undefined;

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
    description: "Relation to the user who made this budget.",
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
    description: "ID of the user who made this budget.",
  })
  public createdByUserId?: ObjectID = undefined;
}
