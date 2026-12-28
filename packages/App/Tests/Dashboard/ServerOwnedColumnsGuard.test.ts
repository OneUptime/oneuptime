import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "Common/Models/DatabaseModels/Index";
import ServerOwned from "Common/Types/Database/ServerOwned";
import {
  TableColumnMetadata,
  getTableColumns,
} from "Common/Types/Database/TableColumn";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * What only OneUptime writes, no page of the Dashboard writes (#20483).
 *
 * A column declared `serverOwned: ServerOwned.Always` - what an agent
 * counted, when it was last heard - is the server's alone. An update that
 * names one is refused whole, whoever sends it, so a page that sends one has
 * nothing of it, on every visit. The server fills such a column itself.
 *
 * This reads every `updateById` in the Dashboard whose `data` is written
 * out, and holds the columns it names to their model. An update put together
 * at run time is not read.
 */

type ModelType = new () => DatabaseBaseModel;

interface UpdatedColumn {
  line: number;
  model: string;
  column: string;
}

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const SOURCE_FILE: RegExp = /\.tsx?$/;

const OWNED_COLUMNS: Set<string> = new Set(
  (AllModelTypes as Array<ModelType>).flatMap(
    (modelType: ModelType): Array<string> => {
      return Object.entries(getTableColumns(new modelType()))
        .filter(([, metadata]: [string, TableColumnMetadata]): boolean => {
          return metadata.serverOwned === ServerOwned.Always;
        })
        .map(([name]: [string, TableColumnMetadata]): string => {
          return `${modelType.name}.${name}`;
        });
    },
  ),
);

function listSourceFiles(directory: string): Array<string> {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const entryPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return listSourceFiles(entryPath);
      }

      return SOURCE_FILE.test(entry.name) ? [entryPath] : [];
    });
}

// The value an object is given for `name`.
function valueOf(
  object: ts.ObjectLiteralExpression,
  name: string,
): ts.Expression | undefined {
  for (const property of object.properties) {
    if (ts.isPropertyAssignment(property) && property.name.getText() === name) {
      let value: ts.Expression = property.initializer;

      while (
        ts.isAsExpression(value) ||
        ts.isSatisfiesExpression(value) ||
        ts.isParenthesizedExpression(value)
      ) {
        value = value.expression;
      }

      return value;
    }
  }

  return undefined;
}

// Every column that an `updateById` in `source` names.
function columnsUpdatedIn(source: string): Array<UpdatedColumn> {
  const updated: Array<UpdatedColumn> = [];
  const file: ts.SourceFile = ts.createSourceFile(
    "Page.tsx",
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    const request: ts.Expression | undefined =
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      node.expression.name.text === "updateById"
        ? node.arguments[0]
        : undefined;

    if (request && ts.isObjectLiteralExpression(request)) {
      const model: ts.Expression | undefined = valueOf(request, "modelType");
      const data: ts.Expression | undefined = valueOf(request, "data");

      if (model && data && ts.isObjectLiteralExpression(data)) {
        for (const property of data.properties) {
          if (property.name) {
            updated.push({
              line:
                file.getLineAndCharacterOfPosition(property.getStart()).line +
                1,
              model: model.getText(),
              column: property.name.getText().replace(/["']/g, ""),
            });
          }
        }
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(file);

  return updated;
}

function isOwned(updated: UpdatedColumn): boolean {
  return OWNED_COLUMNS.has(`${updated.model}.${updated.column}`);
}

describe("columns only OneUptime writes", () => {
  test("no page of the Dashboard sends an update of one", () => {
    const offenders: Array<string> = [];
    let columnsRead: number = 0;

    for (const file of listSourceFiles(DASHBOARD_SRC)) {
      const source: string = fs.readFileSync(file, "utf8");

      if (!source.includes("updateById")) {
        continue;
      }

      for (const updated of columnsUpdatedIn(source)) {
        columnsRead++;

        if (isOwned(updated)) {
          offenders.push(
            `${path.relative(DASHBOARD_SRC, file)}:${updated.line} ${updated.model}.${updated.column}`,
          );
        }
      }
    }

    expect(offenders).toEqual([]);
    // The updates are found: over two hundred columns when this was written.
    expect(columnsRead).toBeGreaterThan(100);
  }, 120000);

  test("an update of how many nodes a cluster has is found", () => {
    const updated: Array<UpdatedColumn> = columnsUpdatedIn(`
      await ModelAPI.updateById({
        modelType: KubernetesCluster,
        id: modelId,
        data: {
          nodeCount,
          name: "production",
        },
      });
    `);

    expect(updated).toEqual([
      { line: 6, model: "KubernetesCluster", column: "nodeCount" },
      { line: 7, model: "KubernetesCluster", column: "name" },
    ]);
    expect(updated.filter(isOwned)).toHaveLength(1);
  });
});
