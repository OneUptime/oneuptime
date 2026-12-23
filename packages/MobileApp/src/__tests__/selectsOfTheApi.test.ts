import fs from "fs";
import path from "path";
import ts from "typescript";
import { describe, expect, test } from "@jest/globals";

/*
 * The server answers a relation of a record, and refuses a relation of that
 * relation: a question with one such column gets 400 and no answer at all.
 * An episode never showed its incidents for that (#17326). Every object of the
 * API modules that names columns to read is looked at here.
 */

const API: string = path.resolve(__dirname, "../api");

// The object's columns, each with what is read of it: null for a plain column.
type Columns = Map<string, Columns | null>;

function unwrapped(node: ts.Expression): ts.Expression {
  return ts.isAsExpression(node) || ts.isParenthesizedExpression(node)
    ? unwrapped(node.expression)
    : node;
}

// What `node` names to read, or null when it is not such an object.
function columnsOf(
  node: ts.Expression,
  constants: Map<string, ts.Expression>,
): Columns | null {
  const value: ts.Expression = unwrapped(node);
  if (ts.isIdentifier(value)) {
    const constant: ts.Expression | undefined = constants.get(value.text);
    return constant ? columnsOf(constant, constants) : null;
  }
  if (!ts.isObjectLiteralExpression(value) || value.properties.length === 0) {
    return null;
  }
  const columns: Columns = new Map();
  for (const property of value.properties) {
    if (ts.isSpreadAssignment(property)) {
      columnsOf(property.expression, constants)?.forEach(
        (inner: Columns | null, name: string): void => {
          columns.set(name, inner);
        },
      );
      continue;
    }
    if (!ts.isPropertyAssignment(property)) {
      return null;
    }
    const name: string = property.name.getText();
    if (property.initializer.kind === ts.SyntaxKind.TrueKeyword) {
      columns.set(name, null);
      continue;
    }
    const inner: Columns | null = columnsOf(property.initializer, constants);
    if (!inner) {
      return null;
    }
    columns.set(name, inner);
  }
  return columns;
}

// The columns of `source` that are two relations away, and how many objects name columns.
function readSource(
  name: string,
  source: string,
): { tooDeep: Array<string>; selects: number } {
  const file: ts.SourceFile = ts.createSourceFile(
    name,
    source,
    ts.ScriptTarget.Latest,
    true,
  );
  const constants: Map<string, ts.Expression> = new Map();
  const objects: Array<ts.ObjectLiteralExpression> = [];
  const walk: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer
    ) {
      constants.set(node.name.text, node.initializer);
    }
    if (ts.isObjectLiteralExpression(node)) {
      objects.push(node);
    }
    ts.forEachChild(node, walk);
  };
  walk(file);

  const tooDeep: Array<string> = [];
  let selects: number = 0;
  for (const object of objects) {
    // A body that names columns and nothing else is not itself a list of columns.
    const columns: Columns | null = columnsOf(object, constants);
    if (!columns || columns.has("select")) {
      continue;
    }
    selects += 1;
    columns.forEach((relation: Columns | null, column: string): void => {
      relation?.forEach((deep: Columns | null, inner: string): void => {
        if (deep) {
          const line: number =
            file.getLineAndCharacterOfPosition(object.getStart()).line + 1;
          tooDeep.push(`${name}:${line} ${column}.${inner}`);
        }
      });
    });
  }
  return { tooDeep, selects };
}

describe("what the app asks the server to read", () => {
  test("no question goes through a relation to another relation", () => {
    const names: Array<string> = fs
      .readdirSync(API)
      .filter((name: string): boolean => {
        return name.endsWith(".ts") && !name.endsWith(".test.ts");
      });
    const read: Array<{ tooDeep: Array<string>; selects: number }> = names.map(
      (name: string) => {
        return readSource(name, fs.readFileSync(path.join(API, name), "utf8"));
      },
    );

    expect(
      read.flatMap((file: { tooDeep: Array<string> }) => {
        return file.tooDeep;
      }),
    ).toEqual([]);
    // It found the questions: the app has more than a hundred.
    expect(
      read.reduce((sum: number, file: { selects: number }): number => {
        return sum + file.selects;
      }, 0),
    ).toBeGreaterThan(100);
  });

  test("a relation of a relation is found, also when a constant or a spread brings it", () => {
    expect(
      readSource(
        "asked.ts",
        `const STATE = { name: true };
const RECORD = { ...BASE, title: true, currentState: STATE };
post({ query: { a: 1 }, select: { _id: true, record: RECORD } });
post({ select: { _id: true, team: { name: true } } });
post({ query: { a: 1 }, select: { ...{ record: { state: { name: true } } } } });`,
      ).tooDeep,
    ).toEqual([
      "asked.ts:3 record.currentState",
      "asked.ts:5 record.state",
      "asked.ts:5 record.state",
    ]);
  });
});
