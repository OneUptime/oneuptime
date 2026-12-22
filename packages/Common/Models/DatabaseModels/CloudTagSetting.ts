import AlertSeverity from "./AlertSeverity";
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import Project from "./Project";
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
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * How a project is told about a new cloud resource without a required tag
 * (#11012), one row per project, made with these defaults the first time
 * anything asks for it:
 *
 *   - who created it (from its account's change log) and its owners are
 *     told, in one email an hour with everything new for them - or one
 *     email for each resource;
 *   - an alert is raised too, to on-call policies, only once someone turns
 *     it on, as a budget's is.
 *
 * Read by the watcher (CloudTagWatcher), which also keeps what it watches
 * here (watchState, server only): when it first saw each account fully
 * listed, so the resources of a first listing are never "new".
 */

const writePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.EditCloudResource,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.CreateCloudResource,
];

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

/*
 * No MCP tools: one row a project's More settings set, which OneUptime
 * makes itself. Its create and delete tools would say nothing an agent
 * needs, and tools/list carries every tool to every client (ToolListBudget).
 */
@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/cloud-tag-setting"))
@TableMetadata({
  tableName: "CloudTagSetting",
  singularName: "Cloud Tag Setting",
  pluralName: "Cloud Tag Settings",
  icon: IconProp.Settings,
  tableDescription:
    "How your project is told about a new cloud resource without a required tag: who is emailed and how often, and whether an alert is raised.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  update: writePermissions,
  delete: [],
})
export default class CloudTagSetting extends BaseModel {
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
    description: "Relation to the project these settings belong to.",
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
    description: "ID of the project these settings belong to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: writePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Tell Who Created It and Its Owners",
    description:
      "Email who created a new resource without a required tag, and its owners. Nobody to tell: the Project Owners.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public notifyPeople?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: writePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "One Email for Each Resource",
    description:
      "Email each new resource on its own, as soon as it is found. Off: one email an hour with everything new.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public emailEachResource?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: writePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Raise an Alert",
    description:
      "Also raise an alert for each account a new resource without a required tag is found in.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  public raiseAlert?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: writePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "alertSeverityId",
    type: TableColumnType.Entity,
    modelType: AlertSeverity,
    title: "Alert Severity",
    description: "The severity of the alerts raised.",
  })
  public alertSeverity?: AlertSeverity = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: writePermissions,
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Alert Severity ID",
    description:
      "ID of the severity of the alerts raised. Empty: the project's least severe.",
  })
  public alertSeverityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: writePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: OnCallDutyPolicy,
    title: "On-Call Policies",
    description: "The on-call policies the alerts page.",
  })
  public onCallDutyPolicies?: Array<OnCallDutyPolicy> = undefined;

  /*
   * What the watcher keeps: when it first saw each account fully listed,
   * and the last day it counted the accounts' resources. Server only.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Watch State",
    description:
      "When OneUptime first saw each account fully listed, and the last day it counted their resources. Used by OneUptime only.",
  })
  public watchState?: JSONObject = undefined;
}
