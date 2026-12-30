import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import EnableMCP from "../../Types/Database/EnableMCP";
import DataAsset from "./DataAsset";
import DataBiConnection from "./DataBiConnection";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import DataBiTool from "../../Types/DataObservability/DataBiTool";
import { DataBiRefreshStatus } from "../../Types/DataObservability/DataDashboardActivity";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * A DASHBOARD OF A BI TOOL, AND THE WATCHED TABLES BEHIND IT.
 *
 * Read from its tool every hour (DataBiSync), never made by hand: its name,
 * where it opens, its folder and owner, and the watched tables its charts
 * query - and, where the tool says (Power BI), how often it is opened and
 * by whom, and the latest refreshes of the data it charts. A table's alerts
 * and Lineage tab list the dashboards built on it, and on the tables built
 * from it.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.TelemetryAdmin,
  Permission.TelemetryMember,
  Permission.TelemetryViewer,
  Permission.ReadDataAsset,
];

// Read from the tool: nobody makes or changes one through the API.
const writePermissions: Array<Permission> = [];

const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: writePermissions,
  read: readPermissions,
  update: [],
};

// OneUptime writes these; people read them.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

const hiddenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: [],
  update: [],
};

@EnableMCP()
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: readPermissions,
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/data-dashboard"))
@TableMetadata({
  tableName: "DataDashboard",
  singularName: "BI Dashboard",
  pluralName: "BI Dashboards",
  icon: IconProp.ChartBar,
  tableDescription:
    "A dashboard of a connected BI tool, with the watched tables its charts query.",
})
export default class DataDashboard extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataBiConnectionId",
    type: TableColumnType.Entity,
    modelType: DataBiConnection,
    title: "BI Tool",
    description: "The BI tool the dashboard was read from.",
  })
  public dataBiConnection?: DataBiConnection = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "BI Tool ID",
    description: "ID of the BI tool the dashboard was read from.",
  })
  public dataBiConnectionId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    title: "Tool",
    allowedValues: Object.values(DataBiTool),
    description: "Which BI tool the dashboard is in.",
    example: "Metabase",
  })
  public tool?: DataBiTool = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    title: "ID in the Tool",
    description: "The dashboard's own ID in its tool.",
    example: "42",
  })
  public externalId?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    title: "Name",
    description: "The dashboard's name, as its tool shows it.",
    example: "Revenue by region",
  })
  public name?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "Link",
    description: "Where the dashboard opens in its tool.",
    example: "https://metabase.acme.com/dashboard/42",
  })
  public url?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "Folder",
    description: "The collection, project, folder or workspace it is in.",
    example: "Finance",
  })
  public folder?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Owner",
    description: "Who owns it in its tool.",
    example: "Ana Lima",
  })
  public owner?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Changed In Tool At",
    description: "When the dashboard last changed in its tool.",
  })
  public changedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Tables",
    description: "How many watched tables its charts query.",
  })
  public tableCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Views",
    description:
      "How many times it was opened in the last 28 days, from its tool's activity log (Power BI).",
  })
  public viewCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Viewers",
    description: "How many people opened it in the last 28 days.",
  })
  public viewerCount?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Viewed At",
    description: "When someone last opened it.",
  })
  public lastViewedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Top Viewers",
    description:
      "Who opened it most in the last 28 days, with how often and when last, and since when its views are counted while the 28 days are still being read.",
  })
  public usageSummary?: JSONObject = undefined;

  // Views by day and by viewer, and the hours read: what the counts above are counted from.
  @ColumnAccessControl(hiddenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Views Ledger",
    description:
      "Its views by day and by viewer, and the hours of its tool's activity log they were read from.",
  })
  public usageLedger?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Last Refresh",
    allowedValues: Object.values(DataBiRefreshStatus),
    description:
      "How the last refresh of the data it charts went (Power BI): Completed, Failed, Cancelled, Disabled, In Progress or Unknown.",
    example: "Completed",
  })
  public lastRefreshStatus?: DataBiRefreshStatus = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Refreshed At",
    description:
      "When the last refresh of the data it charts ended, or started while it runs.",
  })
  public lastRefreshAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Refresh History",
    description:
      "The latest refreshes of the data it charts, each with how it went and a failed one's error, and how many ran and failed in the last seven days.",
  })
  public refreshHistory?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Built On",
    description:
      "What its tool says it is built on (Power BI): the datasets it charts, and where their data comes from - a database, a file, a web page or a dataflow - whether or not OneUptime watches it.",
  })
  public upstream?: JSONObject = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: DataAsset,
    title: "Tables",
    description: "The watched tables the dashboard's charts query.",
  })
  public dataAssets?: Array<DataAsset> = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;
}
