import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import zlib from "zlib";
import AllModelTypes from "../../Models/DatabaseModels/Index";
import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  getTableColumns,
  TableColumnMetadata,
} from "../../Types/Database/TableColumn";
import Dictionary from "../../Types/Dictionary";

/*
 * THE MODELS AND THE SERVER'S SCHEMA SAY THE SAME OF EVERY FIELD.
 *
 * The Dashboard reads what a table and its columns are called, what they
 * hold and which values they take from the models. The API reference, the
 * OpenAPI spec, the Terraform and Crossplane providers, the MCP server and
 * the server itself read it from rust/schema-ir/schema-ir.json.gz. The two
 * are written apart, so a sentence corrected in a model alone goes on
 * telling whoever uses the API what was true before.
 *
 * To change the file, unpack it, change the table's JSON and pack it again:
 *
 *   cargo run --bin oneuptime -- generate schema-unpack
 *   cargo run --bin oneuptime -- generate schema-pack
 */
const SCHEMA_FILE: string = path.resolve(
  __dirname,
  "../../../../rust/schema-ir/schema-ir.json.gz",
);

// What the file says of a table or a column, by the name it has in the file.
type Said = Record<string, unknown>;

interface SchemaTable extends Said {
  // The model's class.
  className: string;
  columns: Array<Said>;
  // The records of other tables that it names: one beside its ID, or a list.
  relations: Array<Said>;
}

const schemaTables: Map<string, SchemaTable> = new Map(
  (
    JSON.parse(zlib.gunzipSync(fs.readFileSync(SCHEMA_FILE)).toString("utf8"))
      .postgresModels as Array<SchemaTable>
  ).map((table: SchemaTable): [string, SchemaTable] => {
    return [table.className, table];
  }),
);

// What the two say differently of `where`, each as one line.
function differences(where: string, model: Said, file: Said): Array<string> {
  return Object.keys(model)
    .filter((what: string): boolean => {
      return JSON.stringify(model[what]) !== JSON.stringify(file[what] ?? null);
    })
    .map((what: string): string => {
      return `${where} ${what}: the model says ${JSON.stringify(model[what])}, the schema file ${JSON.stringify(file[what] ?? null)}`;
    });
}

function saidOfColumn(column: TableColumnMetadata): Said {
  return {
    title: column.title || null,
    description: column.description || null,
    // An enum may give one value two names.
    allowedValues: column.allowedValues
      ? [...new Set(column.allowedValues)]
      : null,
  };
}

describe("The models and the server's schema", () => {
  test("say the same of every table and column", () => {
    const differ: Array<string> = [];
    let compared: number = 0;

    for (const modelType of AllModelTypes) {
      const model: DatabaseBaseModel = new modelType() as DatabaseBaseModel;
      const name: string = modelType.name;
      const table: SchemaTable | undefined = schemaTables.get(name);

      if (!table) {
        differ.push(`${name} is not in the schema file`);
        continue;
      }

      differ.push(
        ...differences(
          name,
          {
            singularName: model.singularName || null,
            pluralName: model.pluralName || null,
            tableDescription: model.tableDescription || null,
          },
          table,
        ),
      );

      const columns: Dictionary<TableColumnMetadata> = getTableColumns(model);

      for (const inFile of [...table.columns, ...table.relations]) {
        const field: string = (inFile["name"] ||
          inFile["propertyName"]) as string;
        const metadata: TableColumnMetadata | undefined = columns[field];

        if (!metadata) {
          differ.push(`${name}.${field} is in the schema file alone`);
          continue;
        }

        differ.push(
          ...differences(`${name}.${field}`, saidOfColumn(metadata), inFile),
        );
        compared++;
      }
    }

    expect(differ).toEqual([]);
    expect(compared).toBeGreaterThan(20000);
  });
});
