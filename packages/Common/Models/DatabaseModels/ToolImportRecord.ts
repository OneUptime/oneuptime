import Project from "./Project";
import ToolImportRun from "./ToolImportRun";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import ToolImportResourceKind from "../../Types/ToolImport/ToolImportResourceKind";
import ToolImportSource from "../../Types/ToolImport/ToolImportSource";

/*
 * WHAT AN IMPORT BROUGHT OVER, REMEMBERED BY THE OTHER TOOL'S ID.
 *
 * One row per OneUptime record an import created (or matched an item to):
 * which tool, which kind, the tool's id for the item, and the record. A
 * second import of the same tool finds an item here and leaves it alone
 * instead of creating it again, so running an import twice never creates
 * anything twice. A record deleted in OneUptime since is created again, and
 * the preview says so.
 *
 * `isComplete` is false while a record with parts (a schedule and its
 * layers, a policy and its levels) is being created, and true once its
 * parts are: a worker that stopped half way leaves a record the next import
 * reports instead of duplicating.
 *
 * Internal: written by the import as root, read by the import. No CRUD API.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "ToolImportRecord",
  singularName: "Tool Import Record",
  pluralName: "Tool Import Records",
  icon: IconProp.InboxArrowDown,
  tableDescription:
    "What an import from another tool brought over, by the other tool's id, so the import never creates the same thing twice. Managed by the server; not user-writable.",
})
export default class ToolImportRecord extends BaseModel {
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
    description: "Relation to Project Resource in which this object belongs",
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
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ToolImportSource),
    title: "Source",
    description: "The tool the item was imported from (ToolImportSource).",
  })
  public source?: ToolImportSource = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ToolImportResourceKind),
    title: "Kind",
    description:
      "What the item is in OneUptime: a person, a team, an on-call schedule (ToolImportResourceKind).",
  })
  public kind?: ToolImportResourceKind = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Source ID",
    description: "The other tool's id for the item.",
  })
  public sourceId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ObjectID,
    title: "Record ID",
    description:
      "The OneUptime record the item became, or was matched to. Its table follows from the kind.",
  })
  public recordId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Name",
    description: "The item's name when it was imported.",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Is Complete",
    description:
      "False while the record's parts (layers, levels) are still being created.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isComplete?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "toolImportRunId",
    type: TableColumnType.Entity,
    modelType: ToolImportRun,
    title: "Import",
    description: "The import that brought the item over.",
  })
  public toolImportRun?: ToolImportRun = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Import ID",
    description: "ID of the import that brought the item over.",
  })
  public toolImportRunId?: ObjectID = undefined;
}
