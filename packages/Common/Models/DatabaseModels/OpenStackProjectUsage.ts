import OpenStackCloud from "./OpenStackCloud";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * ------------------------------------------------------------------
 *                       OpenStackProjectUsage
 * ------------------------------------------------------------------
 *
 * What one project of an OpenStack cloud used in one month, so far, and at each midnight of the last
 * two months what its month had come to by then. `period` says which: "2026-11" is a month, written
 * every quarter of an hour, and "2026-11-05" is that month's figures as they stood at the end of the
 * 5th, written once. A day's own hours are the difference between two such rows.
 *
 * At most (projects x 13 months) + (projects x 62 days) rows, so its size is known before anything's
 * installed, however many instances a cloud runs, and the old rows go away (OpenStackProjectUsageService).
 *
 * Written by the worker (OpenStackUsageRefresh) under isRoot. Users only read these.
 *
 * ------------------------------------------------------------------
 */

const READ_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadOpenStackCloud,
];

// Postgres answers a decimal as text: read it back as the number it is.

@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: READ_PERMISSIONS,
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/openstack-project-usage"))
@TableMetadata({
  tableName: "OpenStackProjectUsage",
  singularName: "OpenStack Project Usage",
  pluralName: "OpenStack Project Usage",
  icon: IconProp.Wallet,
  tableDescription:
    "What one project of an OpenStack cloud used in one period, worked out from the cloud's inventory, and what that comes to at the operator's prices or as CloudKitty rated it. Written by the server; not user-editable. An estimate, never an invoice.",
})
// A page of the largest first, and one project's history.
export default class OpenStackProjectUsage extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the OneUptime project this row belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the OneUptime project this row belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "openStackCloudId",
    type: TableColumnType.Entity,
    modelType: OpenStackCloud,
    title: "OpenStack Cloud",
    description: "Cloud this usage was read from.",
  })
  public openStackCloud?: OpenStackCloud = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "OpenStack Cloud ID",
    description: "ID of the OpenStack Cloud this usage was read from.",
  })
  public openStackCloudId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "OpenStack Project ID",
    description: "The project's id in Keystone.",
  })
  public openStackProjectId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Period",
    description:
      'A month such as "2026-11", so far, or a day such as "2026-11-05": that month\'s figures as they stood at the end of that day.',
  })
  public period?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description:
      "The project's name when it was last read, which outlives the project.",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Domain ID",
    description: "The Keystone domain the project was last read in.",
  })
  public domainId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Domain Name",
    description: "The domain's name when it was last read.",
  })
  public domainName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Quantities",
    description:
      "Instance-hours by flavor, GB-hours by volume type, and floating IP, image and snapshot hours in this period.",
  })
  public quantities?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "vCPU Hours",
    description: "vCPU-hours in this period, shut-off instances included.",
  })
  public vcpuHours?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Memory GB Hours",
    description: "Memory GB-hours in this period, shut-off instances included.",
  })
  public memoryGbHours?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Volume GB Hours",
    description: "Volume GB-hours in this period.",
  })
  public volumeGbHours?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Floating IP Hours",
    description: "Floating IP-hours in this period.",
  })
  public floatingIpHours?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Estimated Cost",
    description:
      "What this period comes to, as CloudKitty rated it or at the operator's prices. Empty when nothing used has a price, which isn't the same as nothing.",
  })
  public estimatedCost?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Last Month Cost",
    description:
      "What last month came to, at today's prices. A month's row only.",
  })
  public lastMonthCost?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "On Course For",
    description:
      "What this month comes to if the project holds what it holds now until the month ends. A month's row only.",
  })
  public onCourseFor?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Growth",
    description:
      "What this month is on course to add on last month, in money where there's a price and in vCPU-hours where there isn't. Empty when there's no last month to compare with.",
  })
  public growth?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Cost Source",
    description:
      "Where the estimated cost came from: cloudkitty or price-list. Empty when there is none.",
  })
  public costSource?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Unpriced Lines",
    description:
      "How many things this project used have no price, so the estimated cost isn't all of it.",
  })
  public unpricedLineCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Sort Value",
    description:
      "What a list of the largest first sorts by: the estimated cost, or vCPU-hours where nothing has a price.",
  })
  public sortValue?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description: "Always null: rows are written by a worker.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: READ_PERMISSIONS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description: "Always null: rows are written by a worker.",
  })
  public createdByUserId?: ObjectID = undefined;
}
