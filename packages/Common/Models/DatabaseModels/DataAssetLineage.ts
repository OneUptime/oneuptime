import Project from "./Project";
import User from "./User";
import DataAsset from "./DataAsset";
import DataPipeline from "./DataPipeline";
import DataAssetLineageSource from "../../Types/DataObservability/DataAssetLineageSource";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * WHAT FEEDS A TABLE: AN EDGE OF LINEAGE.
 *
 * A pipeline run that reads one watched table and writes another says the
 * second is built from the first: one row per pair and pipeline, with when
 * it was last seen. A run that writes a table from data OneUptime does not
 * watch (files, an API, another warehouse) is one row too, with no upstream
 * table, so every table knows the pipelines that write it. The databases
 * say it too, with no pipeline: a query in their own history that read one
 * table and wrote another, and a view over the tables it is defined on
 * (source). A table's page reads it both ways: what it is built from, and
 * what is built from it.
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

// OneUptime writes these from OpenLineage events and database catalogs; people read them.
const serverWrittenColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@CanAccessIfCanReadOn("downstreamDataAsset")
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: readPermissions,
  update: [],
  delete: [],
})
@CrudApiEndpoint(new Route("/data-asset-lineage"))
@TableMetadata({
  tableName: "DataAssetLineage",
  singularName: "Data Asset Lineage",
  pluralName: "Data Asset Lineage",
  icon: IconProp.Workflow,
  tableDescription:
    "One table feeding another, from the pipelines that read the first and write the second, the database's query history, or a view's definition.",
})
export default class DataAssetLineage extends BaseModel {
  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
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
    manyToOneRelationColumn: "upstreamDataAssetId",
    type: TableColumnType.Entity,
    modelType: DataAsset,
    title: "Upstream Table",
    description: "The table the data comes from.",
  })
  public upstreamDataAsset?: DataAsset = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    title: "Upstream Table ID",
    description:
      "ID of the table the data comes from; empty for a pipeline that writes the table from data OneUptime does not watch.",
  })
  public upstreamDataAssetId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "downstreamDataAssetId",
    type: TableColumnType.Entity,
    modelType: DataAsset,
    title: "Downstream Table",
    description: "The table built from it.",
  })
  public downstreamDataAsset?: DataAsset = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Downstream Table ID",
    description: "ID of the table built from it.",
  })
  public downstreamDataAssetId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "dataPipelineId",
    type: TableColumnType.Entity,
    modelType: DataPipeline,
    title: "Data Pipeline",
    description: "The pipeline that moves the data.",
  })
  public dataPipeline?: DataPipeline = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    computed: true,
    title: "Data Pipeline ID",
    description: "ID of the pipeline that moves the data.",
  })
  public dataPipelineId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    title: "Edge Key",
    description:
      "The upstream table, the downstream table and the pipeline together: one row each.",
  })
  public edgeKey?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: true,
    title: "First Seen At",
    description: "When the edge was first seen.",
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: true,
    title: "Last Seen At",
    description:
      "When a run or query last moved data along the edge, or a view was last seen defined on it.",
  })
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataAssetLineageSource),
    required: false,
    title: "Source",
    description:
      "Where the edge was seen: a pipeline's run, the database's query history, or a view's definition. Empty means a pipeline's run.",
  })
  public source?: DataAssetLineageSource = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Seen By",
    description:
      "For an edge from query history: a login or service account whose queries moved the data.",
  })
  public seenBy?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    canReadOnRelationQuery: true,
    title: "Column Mappings",
    description:
      "Which columns of the upstream table feed which columns of the downstream one, when its source names them.",
  })
  public columnMappings?: JSONArray = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;
}
