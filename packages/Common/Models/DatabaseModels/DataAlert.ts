import Alert from "./Alert";
import DataAsset from "./DataAsset";
import DataPipeline from "./DataPipeline";
import DataStore from "./DataStore";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * What a data monitor's alert is about: a table - by its store's monitor and
 * the table its series is, or by its check - a pipeline, or a whole store
 * that stopped reporting. Written as the alert is created
 * (Server/Utils/DataObservability/DataAlertCause), so the open data alerts
 * on what a table is built from are found by lineage; with the alert it is a
 * consequence of, when that one was open first. OneUptime writes these;
 * anyone who may read the project's data assets may read them.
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

const columnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: readPermissions,
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/data-alert"))
@TableMetadata({
  tableName: "DataAlert",
  singularName: "Data Alert",
  pluralName: "Data Alerts",
  icon: IconProp.Alert,
  tableDescription:
    "What a data monitor's alert is about - a table, a pipeline or a store - and the alert it is a consequence of, found by lineage.",
})
export default class DataAlert extends BaseModel {
  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "alertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Alert",
    description: "The alert this is about.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public alert?: Alert = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Alert ID",
    description: "ID of the alert this is about.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  public alertId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataAssetId",
    type: TableColumnType.Entity,
    modelType: DataAsset,
    title: "Data Asset",
    description: "The table the alert is about, when it is about one.",
    example: "e5f6a7b8-d9c0-1234-5678-901234efab56",
  })
  public dataAsset?: DataAsset = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Data Asset ID",
    description: "ID of the table the alert is about, when it is about one.",
    example: "e5f6a7b8-d9c0-1234-5678-901234efab56",
  })
  public dataAssetId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataPipelineId",
    type: TableColumnType.Entity,
    modelType: DataPipeline,
    title: "Data Pipeline",
    description: "The pipeline the alert is about, when it is about one.",
    example: "c3d4e5f6-a7b8-9012-cdef-345678901234",
  })
  public dataPipeline?: DataPipeline = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Data Pipeline ID",
    description: "ID of the pipeline the alert is about, when it is about one.",
    example: "c3d4e5f6-a7b8-9012-cdef-345678901234",
  })
  public dataPipelineId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataStoreId",
    type: TableColumnType.Entity,
    modelType: DataStore,
    title: "Data Store",
    description:
      "The database the alert's table lives in, or the database itself when the whole of it stopped reporting.",
    example: "d4e5f6a7-b8c9-0123-def4-567890123456",
  })
  public dataStore?: DataStore = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Data Store ID",
    description:
      "ID of the database the alert's table lives in, or of the database itself when the whole of it stopped reporting.",
    example: "d4e5f6a7-b8c9-0123-def4-567890123456",
  })
  public dataStoreId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "causeAlertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Cause Alert",
    description:
      "The alert this one is a consequence of: open first, on what the alert's table or pipeline is built from.",
    example: "b2c3d4e5-f6a7-8901-bcde-f12345678901",
  })
  public causeAlert?: Alert = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Cause Alert ID",
    description:
      "ID of the alert this one is a consequence of, found by lineage.",
    example: "b2c3d4e5-f6a7-8901-bcde-f12345678901",
  })
  public causeAlertId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    canReadOnRelationQuery: true,
    title: "Feedback",
    description:
      "What whoever handled the alert said of it: useful, expected, or not an issue.",
  })
  public feedback?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "Feedback At",
    description: "When the feedback was given.",
  })
  public feedbackAt?: Date = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Feedback By User ID",
    description: "Who gave the feedback.",
  })
  public feedbackByUserId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    required: false,
    canReadOnRelationQuery: true,
    title: "Is Cause Confirmed",
    description:
      "Whether the likely cause OneUptime named was the real one, once someone says.",
  })
  public isCauseConfirmed?: boolean = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    canReadOnRelationQuery: true,
    title: "Detected After (Seconds)",
    description:
      "How long after a table's update was due the alert opened; empty for an alert about anything else.",
  })
  public detectedAfterInSeconds?: number = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
    example: "b2c3d4e5-a6b7-8901-2345-678901bcdef0",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "b2c3d4e5-a6b7-8901-2345-678901bcdef0",
  })
  public createdByUserId?: ObjectID = undefined;
}
