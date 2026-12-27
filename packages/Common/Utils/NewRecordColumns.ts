import BaseModel, {
  DatabaseBaseModelType,
} from "../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ServerOwned from "../Types/Database/ServerOwned";
import { TableColumnMetadata } from "../Types/Database/TableColumn";

/*
 * WHAT A NEW RECORD CAN BE GIVEN.
 *
 * An export (ModelImportExport) and a Duplicate (DuplicateRecord) both make a new
 * record out of one there is. Both take their columns from here, read from
 * the model itself, so a column added to a model is in both unless it is
 * left out by name.
 */

// Every model has these, and OneUptime sets them.
const SYSTEM_COLUMNS: ReadonlySet<string> = new Set<string>([
  "_id",
  "createdAt",
  "updatedAt",
  "deletedAt",
  "version",
]);

/*
 * Whether a record is archived is its own state, no setting: a new record
 * made hidden, and never running, would look like one that was lost.
 */
const ARCHIVE_COLUMNS: ReadonlySet<string> = new Set<string>([
  "isArchived",
  "archivedAt",
  "archivedByUserId",
  "archivedByUser",
]);

/**
 * The relations of a model to one record of another, by the column that
 * holds that record's id: "alertSeverityId" to "alertSeverity".
 */
export function getSingleRelations(
  modelType: DatabaseBaseModelType,
): Map<string, string> {
  const model: BaseModel = new modelType();
  const relations: Map<string, string> = new Map<string, string>();

  for (const column of model.getTableColumns().columns) {
    const idColumn: string | undefined =
      model.getTableColumnMetadata(column)?.manyToOneRelationColumn;

    if (idColumn) {
      relations.set(idColumn, column);
    }
  }

  return relations;
}

/**
 * The columns whoever creates a record of a model can give it: not its id
 * and dates, its project or whether it is archived, nor what OneUptime alone
 * writes or works out.
 */
export function getNewRecordColumns(
  modelType: DatabaseBaseModelType,
): Array<string> {
  const model: BaseModel = new modelType();
  const tenantColumn: string | null = model.getTenantColumn();

  return model.getTableColumns().columns.filter((column: string): boolean => {
    const metadata: TableColumnMetadata | undefined =
      model.getTableColumnMetadata(column);

    return (
      Boolean(metadata) &&
      !SYSTEM_COLUMNS.has(column) &&
      !ARCHIVE_COLUMNS.has(column) &&
      (!tenantColumn ||
        (column !== tenantColumn &&
          metadata!.manyToOneRelationColumn !== tenantColumn)) &&
      !metadata!.computed &&
      !metadata!.forceGetDefaultValueOnCreate &&
      metadata!.serverOwned !== ServerOwned.Always &&
      (model.getColumnAccessControlFor(column)?.create.length || 0) > 0
    );
  });
}
