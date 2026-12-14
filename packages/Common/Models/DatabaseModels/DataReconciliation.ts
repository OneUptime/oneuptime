import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import EnableMCP from "../../Types/Database/EnableMCP";
import DataAsset from "./DataAsset";
import DataCheck from "./DataCheck";
import Monitor from "./Monitor";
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
import {
  DataReconciliationMeasure,
  DataReconciliationStatus,
  DataReconciliationToleranceType,
} from "../../Types/DataObservability/DataReconciliation";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * A RECONCILIATION: TWO COPIES OF THE SAME DATA, KEPT HONEST.
 *
 * One measure of two tables - their rows, a column's sum or distinct
 * values, or a query's number - in the same database or two different ones,
 * with how far apart they may be: an absolute amount, or a percentage of
 * the source's value (DataReconciliation). Each side is read by a data
 * check of its own (sourceDataCheckId, targetDataCheckId), made and kept by
 * the reconciliation (DataReconciliationSync), with its store's collection;
 * the two values are compared once read together, and written as
 * oneuptime.data.reconciliation.drifted, which its monitor alerts on.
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

// A reconciliation checks two tables: whoever may edit a table may make one.
const writePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.TelemetryAdmin,
  Permission.TelemetryMember,
  Permission.EditDataAsset,
];

const editableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: writePermissions,
  read: readPermissions,
  update: writePermissions,
};

// Set once, when the reconciliation is made.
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
  create: writePermissions,
  read: readPermissions,
  update: writePermissions,
  delete: writePermissions,
})
@CrudApiEndpoint(new Route("/data-reconciliation"))
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@TableMetadata({
  tableName: "DataReconciliation",
  singularName: "Data Reconciliation",
  pluralName: "Data Reconciliations",
  icon: IconProp.Scale,
  tableDescription:
    "One measure of two tables - rows, a sum, distinct values, a query's number - compared, in one database or two, with a tolerance, and an alert when they drift.",
})
export default class DataReconciliation extends BaseModel {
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

  @ColumnAccessControl(editableColumnAccess)
  @UniqueNameWhenRequired()
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    title: "Name",
    description: "What the reconciliation is called, as its alert names it.",
    example: "Orders: app vs warehouse",
  })
  public name?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "Description",
    description: "Why the two must agree, and what to do when they do not.",
  })
  public description?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Interval (Minutes)",
    description:
      "How often both sides are read and compared: every 15 minutes, hour, 6 hours or day.",
    example: 60,
  })
  public intervalInMinutes?: number = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataReconciliationToleranceType),
    required: true,
    title: "Tolerance Type",
    description:
      "How the tolerance is read: Absolute, an amount, or Percent, of the source's value.",
    example: "Percent",
  })
  public toleranceType?: DataReconciliationToleranceType = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: true,
    title: "Tolerance",
    description:
      "How far apart the two may be before they have drifted: 0 means they must agree exactly.",
    example: 0.5,
  })
  public tolerance?: number = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "sourceDataAssetId",
    type: TableColumnType.Entity,
    modelType: DataAsset,
    title: "Source Table",
    description: "The source table the reconciliation reads.",
  })
  public sourceDataAsset?: DataAsset = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Source Table ID",
    description: "ID of the source table the reconciliation reads.",
  })
  public sourceDataAssetId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataReconciliationMeasure),
    required: true,
    title: "Source Measure",
    description: "What is measured of the source table.",
    example: "Row Count",
  })
  public sourceMeasure?: DataReconciliationMeasure = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Source Column",
    description: "For Sum or Distinct Count: the column of the source table.",
    example: "amount",
  })
  public sourceColumnName?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: false,
    title: "Source Custom SQL",
    description:
      "For Custom SQL: a read-only query of the source's database returning one number, as value.",
  })
  public sourceCustomSql?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "sourceDataCheckId",
    type: TableColumnType.Entity,
    modelType: DataCheck,
    title: "Source Check",
    description:
      "The data check that reads the source, made and kept by the reconciliation.",
  })
  public sourceDataCheck?: DataCheck = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Source Check ID",
    description:
      "ID of the data check that reads the source, made and kept by the reconciliation.",
  })
  public sourceDataCheckId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    computed: true,
    title: "Source Value",
    description: "The source's value at the latest comparison.",
  })
  public sourceValue?: number = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "targetDataAssetId",
    type: TableColumnType.Entity,
    modelType: DataAsset,
    title: "Target Table",
    description: "The target table the reconciliation reads.",
  })
  public targetDataAsset?: DataAsset = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Target Table ID",
    description: "ID of the target table the reconciliation reads.",
  })
  public targetDataAssetId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataReconciliationMeasure),
    required: true,
    title: "Target Measure",
    description: "What is measured of the target table.",
    example: "Row Count",
  })
  public targetMeasure?: DataReconciliationMeasure = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Target Column",
    description: "For Sum or Distinct Count: the column of the target table.",
    example: "amount",
  })
  public targetColumnName?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    type: TableColumnType.VeryLongText,
    required: false,
    title: "Target Custom SQL",
    description:
      "For Custom SQL: a read-only query of the target's database returning one number, as value.",
  })
  public targetCustomSql?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "targetDataCheckId",
    type: TableColumnType.Entity,
    modelType: DataCheck,
    title: "Target Check",
    description:
      "The data check that reads the target, made and kept by the reconciliation.",
  })
  public targetDataCheck?: DataCheck = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Target Check ID",
    description:
      "ID of the data check that reads the target, made and kept by the reconciliation.",
  })
  public targetDataCheckId?: ObjectID = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    computed: true,
    title: "Target Value",
    description: "The target's value at the latest comparison.",
  })
  public targetValue?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    computed: true,
    title: "Difference",
    description:
      "The target's value less the source's, at the latest comparison.",
  })
  public difference?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    computed: true,
    title: "Difference (%)",
    description:
      "The difference as a percentage of the source's value, at the latest comparison.",
  })
  public differencePercent?: number = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(DataReconciliationStatus),
    required: false,
    computed: true,
    title: "Status",
    description:
      "In Step, Drifted, Waiting for both sides to be read together, or Failed when a side's check could not run.",
    example: "In Step",
  })
  public status?: DataReconciliationStatus = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    computed: true,
    title: "Status Message",
    description: "Why the reconciliation is waiting or failed.",
  })
  public statusMessage?: string = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    title: "Compared At",
    description: "When the later of the two compared values was read.",
  })
  public comparedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    computed: true,
    title: "Status Changed At",
    description: "When the status last changed.",
  })
  public statusChangedAt?: Date = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "monitorId",
    type: TableColumnType.Entity,
    modelType: Monitor,
    title: "Monitor",
    description: "The Metrics monitor that alerts when the two drift.",
  })
  public monitor?: Monitor = undefined;

  @ColumnAccessControl(serverWrittenColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Monitor ID",
    description: "ID of the Metrics monitor that alerts when the two drift.",
  })
  public monitorId?: ObjectID = undefined;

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
