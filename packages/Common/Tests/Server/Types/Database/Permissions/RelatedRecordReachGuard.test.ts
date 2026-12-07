import PostgresAppInstance from "../../../../../Server/Infrastructure/PostgresDatabase";
import OwnedScopePermission from "../../../../../Server/Types/Database/Permissions/OwnedScopePermission";
import ReadPermission from "../../../../../Server/Types/Database/Permissions/ReadPermission";
import QueryUtil from "../../../../../Server/Types/Database/QueryUtil";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Entities from "../../../../../Models/DatabaseModels/Index";
import { ColumnAccessControl } from "../../../../../Types/BaseDatabase/AccessControl";
import RelationReadersUtil from "../../../../../Types/Database/RelationReadersUtil";
import {
  getTableColumns,
  TableColumnMetadata,
} from "../../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../../Types/Database/TableColumnType";
import Dictionary from "../../../../../Types/Dictionary";
import ObjectID from "../../../../../Types/ObjectID";
import Permission from "../../../../../Types/Permission";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

/*
 * EVERY COLUMN HELD TO ITS OWN READ THROUGH A RELATION IS ONE THE REACH CAN
 * WEIGH (#10472, Server/Types/Database/Permissions/RelatedRecordReach).
 *
 * A column a relation reads only for those who may read it on the related
 * record (RelationReaders.ColumnReaders) is read, filtered and ordered
 * through the relation on the related records its reader may read it on
 * themselves - by their labels, owners and blocks, and the read of the
 * record a model is read through. The reach weighs the column's own grant
 * and its table's blocks, and that is the whole of a direct read only while:
 *
 *   - the column's read list is some of its table's: its grant then never
 *     reaches a record its table's does not, and its table's blocks with
 *     labels are its own. A column readable by a permission that does not
 *     read the table fails this guard, naming it: weigh the table's grant
 *     beside the column's in RelatedRecordReach.getReach first;
 *   - the label rule can follow the model: its labels' join table, the
 *     labelled records its rows name, the record it is read through, the
 *     record it takes its owners from.
 *
 * A model whose rows carry no labels and name no labelled record is about
 * no label of its own: a grant limited to labels reaches each of its rows,
 * a block with labels takes none away (ReadPermission.namesLabelledRecords),
 * and its columns are weighed by the record it is read through - a playbook
 * run's by its security case's labels - by blocks with no labels and by the
 * Owned scope. Those are listed below, so a new one is looked at.
 */

const MODELS: Array<{ new (): BaseModel }> = Entities as Array<{
  new (): BaseModel;
}>;

// Models with held columns whose own rows are about no label.
const ABOUT_NO_LABEL: ReadonlyArray<string> = [
  /*
   * A project's holidays, kept once for every schedule layer and on-call
   * rule that names the calendar (#12639): it carries no labels of its own.
   */
  "HolidayCalendar",
  "SecurityEventConnection",
  // Read through its security case, whose labels it is weighed by.
  "SecurityPlaybookRun",
  "ThreatIntelFeed",
];

interface HeldModel {
  modelType: { new (): BaseModel };
  tableName: string;
  columns: Array<string>;
}

// Every model with a column held to its own read through a relation, and those columns.
function getHeldModels(): Array<HeldModel> {
  const held: Array<HeldModel> = [];

  for (const modelType of MODELS) {
    const model: BaseModel = new modelType();
    const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);
    const heldColumns: Array<string> = Object.keys(columns).filter(
      (column: string): boolean => {
        return RelationReadersUtil.isHeldToItsOwnRead(columns[column]);
      },
    );

    if (heldColumns.length > 0) {
      held.push({
        modelType: modelType,
        tableName: model.tableName || modelType.name,
        columns: heldColumns,
      });
    }
  }

  return held;
}

let dataSource: DataSource;

beforeAll(async () => {
  dataSource = new DataSource({ type: "postgres", entities: Entities });
  await (
    dataSource as unknown as { buildMetadatas: () => Promise<void> }
  ).buildMetadatas();

  // The join tables, from the models' metadata, as on a database.
  jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(dataSource);
});

afterAll(() => {
  jest.restoreAllMocks();
});

describe("every column held to its own read through a relation", () => {
  test("there are such columns to weigh: the guard reads the models", () => {
    const tables: Array<string> = getHeldModels().map(
      (model: HeldModel): string => {
        return model.tableName;
      },
    );

    expect(tables).toContain("DataStore");
    expect(tables).toContain("Probe");
    expect(tables).toContain("SecurityPlaybookRun");
  });

  test("is read by some of its table's readers: never by one who may not read the table", () => {
    const wider: Array<string> = [];

    for (const held of getHeldModels()) {
      const model: BaseModel = new held.modelType();
      const tableRead: Array<Permission> = model.getReadPermissions() || [];
      const access: Dictionary<ColumnAccessControl> =
        model.getColumnAccessControlForAllColumns();

      for (const column of held.columns) {
        const outside: Array<Permission> = (access[column]?.read || []).filter(
          (permission: Permission): boolean => {
            return !tableRead.includes(permission);
          },
        );

        if (outside.length > 0) {
          wider.push(`${held.tableName}.${column}: ${outside.join(", ")}`);
        }
      }
    }

    expect(wider).toEqual([]);
  });

  test("is of a model the label rule can follow: its labels, the records it names and the record it is read through", () => {
    const LABEL: Array<ObjectID> = [
      new ObjectID("10472000-0000-4000-8000-0000000000f1"),
    ];
    const unfollowed: Array<string> = [];

    for (const held of getHeldModels()) {
      const model: BaseModel = new held.modelType();
      const labelsColumn: string | null = model.getAccessControlColumn();

      try {
        if (
          labelsColumn &&
          !QueryUtil.getManyToManyRelationMetadata(held.modelType, labelsColumn)
        ) {
          unfollowed.push(`${held.tableName}: its labels`);
        }

        // Each part of the rule throws for what it cannot follow.
        ReadPermission.getBlockedLabelsCondition(held.modelType, LABEL);
        ReadPermission.getGrantedLabelsCondition(held.modelType, LABEL);

        const parent: {
          relation: string;
          column: TableColumnMetadata;
        } | null = ReadPermission.getDeclaredParent(held.modelType);

        if (parent) {
          if (
            parent.column.type !== TableColumnType.Entity &&
            parent.column.type !== TableColumnType.EntityArray
          ) {
            unfollowed.push(`${held.tableName}: the record it is read through`);
          }

          ReadPermission.getParentLabelsCondition(held.modelType, LABEL);
          ReadPermission.getParentBlockedLabelsCondition(held.modelType, LABEL);
        }

        OwnedScopePermission.getOwnedThrough(held.modelType);
      } catch (error) {
        unfollowed.push(`${held.tableName}: ${(error as Error).message}`);
      }
    }

    expect(unfollowed).toEqual([]);
  });

  test("of a model about no label is listed, so a new one is looked at", () => {
    const aboutNoLabel: Array<string> = getHeldModels()
      .filter((held: HeldModel): boolean => {
        return !ReadPermission.namesLabelledRecords(held.modelType);
      })
      .map((held: HeldModel): string => {
        return held.tableName;
      })
      .sort();

    expect(aboutNoLabel).toEqual([...ABOUT_NO_LABEL].sort());
  });
});
