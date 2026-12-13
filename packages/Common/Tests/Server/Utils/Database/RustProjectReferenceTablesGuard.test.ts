import DatabaseBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import ProjectReferencesService, {
  ProjectReferenceWrite,
} from "../../../../Server/Services/ProjectReferencesService";
import ProjectReferenceCheck, {
  JsonReferenceColumn,
  ProjectReferenceColumn,
} from "../../../../Server/Utils/Database/ProjectReferenceCheck";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST DATABASE LAYER CHECKS REFERENCES ON THE TABLES NODE DOES.
 *
 * Rust's PgService runs ProjectReferencesService's check (ou-db-pg's
 * project_references) on the tables listed in
 * rust/crates/ou-db-pg/src/project_reference_tables.rs, which
 * Scripts/RustCodegen/GenerateProjectReferenceTables.js writes from Node's
 * sources. This holds that list to Node's services as they load:
 *
 *   - its tables are exactly those of the services that extend
 *     ProjectReferencesService, through any base;
 *   - each table's lists and relations are ProjectReferenceCheck's, in its
 *     order, with the same id column, name and table they name;
 *   - whether OneUptime's own writes are checked is checksServerWrites();
 *   - the references a service may check itself
 *     (getRelationsCheckedByService, getListsCheckedByService, on a create
 *     or an update, by OneUptime or by a person) are the ones Rust lets a
 *     table's hooks take over, and no more;
 *   - its JSON columns are getJsonReferenceColumns().
 *
 * A service or a model that changes any of that fails here until the
 * generator is run again: `node Scripts/RustCodegen/GenerateProjectReferenceTables.js`.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../../..",
);
const RUST_TABLES_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-db-pg/src/project_reference_tables.rs",
);
const SERVICES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../Server/Services",
);

interface ReferenceColumnEntry {
  column: string;
  idColumn: string | null;
  isList: boolean;
  modelName: string;
  target: string;
}

interface ReferenceTableEntry {
  table: string;
  checksServerWrites: boolean;
  columns: Array<ReferenceColumnEntry>;
  checkedByService: Array<string>;
  jsonColumns: Array<string>;
}

// A Rust string literal's text: the generator writes JSON's escapes.
const STRING_LITERAL: string = String.raw`"((?:[^"\\]|\\.)*)"`;

function readString(literal: string): string {
  return JSON.parse(`"${literal}"`) as string;
}

function readStrings(list: string): Array<string> {
  return Array.from(list.matchAll(new RegExp(STRING_LITERAL, "g"))).map(
    (match: RegExpMatchArray): string => {
      return readString(match[1]!);
    },
  );
}

function readField(entry: string, field: string): string {
  const match: RegExpMatchArray | null = entry.match(
    new RegExp(String.raw`\b${field}: ([^,\n]+),`),
  );

  if (!match) {
    throw new Error(`${field} is missing from ${entry.slice(0, 200)}`);
  }

  return match[1]!.trim();
}

function readList(entry: string, field: string): string {
  const match: RegExpMatchArray | null = entry.match(
    new RegExp(String.raw`\b${field}: &\[([^\]]*)\]`),
  );

  if (!match) {
    throw new Error(`${field} is missing from ${entry.slice(0, 200)}`);
  }

  return match[1]!;
}

function readRustTables(): Array<ReferenceTableEntry> {
  const source: string = fs.readFileSync(RUST_TABLES_FILE, "utf8");

  return source
    .split("ProjectReferenceTable {")
    .slice(1)
    .map((entry: string): ReferenceTableEntry => {
      const columns: Array<ReferenceColumnEntry> = entry
        .split("ReferenceColumn {")
        .slice(1)
        .map((column: string): ReferenceColumnEntry => {
          const idColumn: string = readField(column, "id_column");

          return {
            column: readString(readField(column, "column").slice(1, -1)),
            idColumn:
              idColumn === "None"
                ? null
                : readString(idColumn.slice('Some("'.length, -'")'.length)),
            isList: readField(column, "is_list") === "true",
            modelName: readString(readField(column, "model_name").slice(1, -1)),
            target: readString(readField(column, "target").slice(1, -1)),
          };
        });

      return {
        table: readString(readField(entry, "table").slice(1, -1)),
        checksServerWrites: readField(entry, "checks_server_writes") === "true",
        columns: columns,
        checkedByService: readStrings(readList(entry, "checked_by_service")),
        jsonColumns: readStrings(readList(entry, "json_columns")),
      };
    });
}

// What a service may answer only for the write it is asked about.
interface ServiceExceptions {
  getRelationsCheckedByService(write?: ProjectReferenceWrite): Array<string>;
  getListsCheckedByService(write?: ProjectReferenceWrite): Array<string>;
  getJsonReferenceColumns(): Array<JsonReferenceColumn>;
  checksServerWrites(): boolean;
}

const WRITES: Array<ProjectReferenceWrite> = (
  [
    { isRoot: true },
    {
      tenantId: new ObjectID("11111111-1111-4111-8111-111111111111"),
      userId: new ObjectID("22222222-2222-4222-8222-222222222222"),
    },
  ] as Array<DatabaseCommonInteractionProps>
).flatMap(
  (props: DatabaseCommonInteractionProps): Array<ProjectReferenceWrite> => {
    return [
      { kind: "create", props: props },
      { kind: "update", props: props },
    ];
  },
);

function readNodeTable(
  service: ProjectReferencesService<DatabaseBaseModel>,
): ReferenceTableEntry {
  const model: DatabaseBaseModel = service.getModel();
  const exceptions: ServiceExceptions = service as unknown as ServiceExceptions;
  const checkedByService: Set<string> = new Set<string>();

  for (const write of WRITES) {
    for (const name of [
      ...exceptions.getRelationsCheckedByService(write),
      ...exceptions.getListsCheckedByService(write),
    ]) {
      checkedByService.add(name);
    }
  }

  return {
    table: model.tableName as string,
    checksServerWrites: exceptions.checksServerWrites(),
    columns: ProjectReferenceCheck.getReferenceColumns(model).map(
      (column: ProjectReferenceColumn): ReferenceColumnEntry => {
        return {
          column: column.column,
          idColumn: column.idColumn || null,
          isList: column.isList,
          modelName: column.modelName,
          target: column.service.getModel().tableName as string,
        };
      },
    ),
    checkedByService: Array.from(checkedByService).sort(),
    jsonColumns: exceptions
      .getJsonReferenceColumns()
      .map((column: JsonReferenceColumn): string => {
        return column.column;
      }),
  };
}

// A service file exports its instance as its default.
const DEFAULT_EXPORT: RegExp = /^export default\b/m;

// Every service instance Node exports that extends ProjectReferencesService.
function loadReferenceServices(): Array<
  ProjectReferencesService<DatabaseBaseModel>
> {
  return fs
    .readdirSync(SERVICES_DIRECTORY)
    .filter((file: string): boolean => {
      return (
        file.endsWith(".ts") &&
        DEFAULT_EXPORT.test(
          fs.readFileSync(path.join(SERVICES_DIRECTORY, file), "utf8"),
        )
      );
    })
    .map((file: string): unknown => {
      return (
        jest.requireActual(path.join(SERVICES_DIRECTORY, file)) as {
          default: unknown;
        }
      ).default;
    })
    .filter(
      (
        service: unknown,
      ): service is ProjectReferencesService<DatabaseBaseModel> => {
        return (
          service instanceof ProjectReferencesService &&
          service instanceof DatabaseService
        );
      },
    );
}

describe("RustProjectReferenceTablesGuard", () => {
  const rustTables: Array<ReferenceTableEntry> = readRustTables();
  const services: Array<ProjectReferencesService<DatabaseBaseModel>> =
    loadReferenceServices();
  const nodeTables: Map<string, ReferenceTableEntry> = new Map<
    string,
    ReferenceTableEntry
  >();
  // Tables two services extending ProjectReferencesService serve.
  const servedTwice: Array<string> = [];

  for (const service of services) {
    const table: ReferenceTableEntry = readNodeTable(service);

    if (nodeTables.has(table.table)) {
      servedTwice.push(table.table);
    }

    nodeTables.set(table.table, table);
  }

  test("the generated file lists each table once, by name", () => {
    const names: Array<string> = rustTables.map(
      (table: ReferenceTableEntry): string => {
        return table.table;
      },
    );

    expect(names.length).toBeGreaterThan(400);
    // Rust finds a table by a binary search of the list.
    expect(names).toEqual(
      [...names].sort((a: string, b: string): number => {
        return a < b ? -1 : a > b ? 1 : 0;
      }),
    );
    expect(new Set(names).size).toBe(names.length);
  });

  test("its tables are those of Node's ProjectReferencesService subclasses", () => {
    // One service per table, so one answer to what is checked.
    expect(servedTwice).toEqual([]);
    expect(
      rustTables
        .map((table: ReferenceTableEntry): string => {
          return table.table;
        })
        .sort(),
    ).toEqual(Array.from(nodeTables.keys()).sort());
  });

  test("each table is checked as its Node service checks it", () => {
    for (const rustTable of rustTables) {
      expect(rustTable).toEqual(nodeTables.get(rustTable.table));
    }
  });
});
