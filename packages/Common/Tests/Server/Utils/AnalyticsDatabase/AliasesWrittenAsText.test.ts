import { bareIdentifier } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { listServerSourceFiles } from "../../../Helpers/ClickhouseAliasScan";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * GUARD: NO SQL TEMPLATE BINDS AN ALIAS AS A PARAMETER (#12724).
 *
 * The SQL template tag binds a string it is handed as an Identifier
 * parameter. Right after AS, that is an alias bound so: `attributes[...] AS
 * {p1:Identifier}`. ClickHouse 26.7 reads it; 24.8 refuses it as a syntax
 * error. The trace and log analytics split by an attribute, and the keys
 * and values of the metrics the platform records itself, failed so on 24.8.
 * An alias is appended as text instead, through bareIdentifier, which
 * refuses anything but letters, digits and _.
 *
 * This reads each SQL`...` template of the server code and fails on an
 * interpolation that stands right after AS. The scanner is pinned on
 * source written here first, then run over the real tree with a check that
 * it read it.
 */

interface BoundAlias {
  line: number;
  text: string;
}

// The index just past a quoted string that opens at `start`.
function skipString(source: string, start: number): number {
  const quote: string = source[start]!;
  let position: number = start + 1;

  while (position < source.length && source[position] !== quote) {
    position += source[position] === "\\" ? 2 : 1;
  }

  return position + 1;
}

// The index just past the "}" closing an interpolation whose "${" ends at `start`.
function skipInterpolation(source: string, start: number): number {
  let depth: number = 1;
  let position: number = start;

  while (position < source.length) {
    const character: string = source[position]!;

    if (character === "'" || character === '"') {
      position = skipString(source, position);
      continue;
    }

    if (character === "`") {
      position = skipTemplate(source, position);
      continue;
    }

    if (character === "{") {
      depth++;
    } else if (character === "}") {
      depth--;

      if (depth === 0) {
        return position + 1;
      }
    }

    position++;
  }

  return position;
}

// The index just past a template literal that opens at `start`.
function skipTemplate(source: string, start: number): number {
  let position: number = start + 1;

  while (position < source.length && source[position] !== "`") {
    if (source[position] === "\\") {
      position += 2;
    } else if (source.startsWith("${", position)) {
      position = skipInterpolation(source, position + 2);
    } else {
      position++;
    }
  }

  return position + 1;
}

// Each interpolation of a SQL`...` template that stands right after AS.
function aliasesBoundIn(source: string): Array<BoundAlias> {
  const found: Array<BoundAlias> = [];
  const tag: RegExp = /(?<![\w$])SQL`/g;
  // Template text that ends in AS, and whatever space follows it.
  const endsInAs: RegExp = /\bAS\s+$/i;

  for (const match of source.matchAll(tag)) {
    let position: number = match.index! + match[0].length;
    // The template's own text since its last interpolation.
    let text: string = "";

    while (position < source.length && source[position] !== "`") {
      if (source[position] === "\\") {
        text += source.slice(position, position + 2);
        position += 2;
        continue;
      }

      if (source.startsWith("${", position)) {
        if (endsInAs.test(text)) {
          found.push({
            line: source.slice(0, position).split("\n").length,
            text: source.slice(position, position + 40),
          });
        }

        position = skipInterpolation(source, position + 2);
        text = "";
        continue;
      }

      text += source[position];
      position++;
    }
  }

  return found;
}

describe("bareIdentifier", () => {
  test("hands back a name of letters, digits and _ that does not start with a digit", () => {
    for (const name of ["dim_0_http_route", "time", "_x", "A1", "attributes"]) {
      expect(bareIdentifier(name)).toBe(name);
    }
  });

  test("refuses anything that could be read as more than a name", () => {
    for (const name of [
      "",
      "1a",
      "a b",
      "a-b",
      "a.b",
      "`a`",
      "a'b",
      'a"b',
      "a;b",
      "a\nb",
      "a)",
      "名前",
    ]) {
      expect((): string => {
        return bareIdentifier(name);
      }).toThrow("is not a bare identifier");
    }
  });
});

describe("the scanner", () => {
  test("finds an interpolation right after AS in a SQL template, whatever stands around it", () => {
    const source: string = [
      "const a = SQL`SELECT x AS ${alias} FROM t`;",
      "const b = SQL`SELECT ${{ type: T, value: `x${y}` }} AS v, y AS ${name}`;",
      "const c = SQL`SELECT x as   ${lower}`;",
      "const d = SQL`SELECT x AS",
      "  ${split}`;",
    ].join("\n");

    expect(
      aliasesBoundIn(source).map((found: BoundAlias): number => {
        return found.line;
      }),
    ).toEqual([1, 2, 3, 5]);
  });

  test("leaves alone an alias written as text, and a value that is no alias", () => {
    const source: string = [
      "const a = SQL`SELECT ${{ type: T, value: 1 }} AS v FROM ${table}`;",
      "statement.append(` AS ${alias}`);",
      "statement.append(`, toString(${key}) AS ${alias}`);",
      "const b = SQL`SELECT count() AS cnt FROM t WHERE x = ${{ type: T, value: 'AS ${y}' }}`;",
      "const c = toSQL`x AS ${y}`;",
    ].join("\n");

    expect(aliasesBoundIn(source)).toEqual([]);
  });
});

describe("the server code", () => {
  const roots: Array<string> = [
    "packages/Common/Server",
    "packages/Common/Utils",
    "packages/Common/Types",
    "packages/App/FeatureSet",
    "ee/Server",
  ].filter((root: string): boolean => {
    // ee/ is not checked out where Core is tested on its own.
    return fs.existsSync(path.join(REPOSITORY_DIRECTORY, root));
  });
  const files: Array<string> = listServerSourceFiles(
    roots,
    new Set<string>([
      "Dashboard",
      "AdminDashboard",
      "StatusPage",
      "Accounts",
      "PublicDashboard",
      "Docs",
      "Home",
      "Tests",
    ]),
  );

  test("is read: its SQL templates are found", () => {
    const templates: number = files.reduce(
      (count: number, file: string): number => {
        const source: string = fs.readFileSync(
          path.join(REPOSITORY_DIRECTORY, file),
          "utf8",
        );

        return count + (source.match(/(?<![\w$])SQL`/g) || []).length;
      },
      0,
    );

    expect(files.length).toBeGreaterThan(500);
    expect(templates).toBeGreaterThan(500);
  });

  test("binds no alias as a parameter: each is appended as text (#12724)", () => {
    const bound: Array<string> = files.flatMap(
      (file: string): Array<string> => {
        const source: string = fs.readFileSync(
          path.join(REPOSITORY_DIRECTORY, file),
          "utf8",
        );

        return aliasesBoundIn(source).map((found: BoundAlias): string => {
          return `${file}:${found.line}: AS ${found.text}`;
        });
      },
    );

    expect(bound).toEqual([]);
  });
});
