import {
  listScanRoots,
  listSourceFiles,
  toRelativePath,
} from "../ForeignHiddenRuleGuard";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * NO BROWSER CODE READS A CLASS'S OWN NAME (#12419).
 *
 * In a production bundle, a class's own name is whatever the bundler left
 * of it. esbuild keeps names for now (keepNames, Common/UI/esbuild-config.js),
 * at 4% to 5% of every first load: a __name() call for every named
 * function. Code that needs a model's name reads its table's name instead.
 * That is the name the server knows the model by: Realtime's rooms,
 * getModelTypeByName, saved filters and form ids.
 *
 * This guard keeps it that way, so keepNames can be turned off without a
 * page going quiet. It fails on:
 *   - a .name read of a model type (modelType, ModelType, entityType,
 *     EntityType, modelClass);
 *   - a .name read of a class imported from Models;
 *   - any .constructor.name.
 * It reads every browser module: each feature set's src, Common's UI,
 * Types, Utils and Models, and ee's Dashboard and AdminDashboard when the
 * checkout has ee/.
 *
 * The detector reads the spellings the code uses. When this guard was
 * written, TypeScript's checker swept every frontend's program for every
 * .name read on a value whose type is a function or a class. It found 15,
 * all of them model types, and they now read the table's name.
 */

// packages/Common/Tests/UI -> the repository root.
const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

// Where a browser module may read a class's name, and why.
const ALLOWED: Record<string, string> = {
  "packages/App/FeatureSet/BrowserRecorder/src/ConsoleRecorder.ts":
    "It describes the values a customer's page logs by their constructors' names: that page's classes, named as its own build left them.",
  "packages/Common/Utils/DeveloperDocs/CliResources.ts":
    "The CLI's and the docs': no frontend imports it. A model without a table name falls back to its class's name.",
};

// A model type's name: props.modelType.name, customFieldsModelType?.name, (f.filterEntityType as any).name.
const MODEL_TYPE_NAME: RegExp =
  /(?:[mM]odelType|[eE]ntityType|[mM]odelClass)\b(?:\s+as\s+[\w.<>[\]]+)?\)?[?!]?\.name\b/;

// Any constructor's name: value.constructor.name, this.constructor?.name.
const CONSTRUCTOR_NAME: RegExp = /\.constructor\??\.name\b/;

// A model class imported by name, from a model's own module.
const MODEL_IMPORT: RegExp =
  /import\s+(\w+)\s*(?:,\s*\{[^}]*\})?\s+from\s+"[^"]*\/Models\/(?:DatabaseModels|AnalyticsModels)\/[^"]*"/g;

// A test's own module, which no bundle holds.
const TEST_FILE: RegExp = /\.(test|spec)\.tsx?$/;

const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const NOT_A_LINE_BREAK: RegExp = /[^\n]/g;
// A line comment: a // that no ":" or quote is right before (so not a URL).
const LINE_COMMENT: RegExp = /(^|[^:"'`\\])\/\/.*$/;

interface ClassNameRead {
  line: number;
  text: string;
}

/*
 * The source with its comments blanked: what a comment says of a model's
 * name column ("Monitor.name is varchar(100)") is not a read. Blanked, not
 * removed, so every line keeps its number.
 */
const withoutComments: (source: string) => string = (
  source: string,
): string => {
  return source
    .replace(BLOCK_COMMENT, (comment: string): string => {
      return comment.replace(NOT_A_LINE_BREAK, " ");
    })
    .split("\n")
    .map((line: string): string => {
      return line.replace(LINE_COMMENT, "$1");
    })
    .join("\n");
};

// Every line of a module that reads a class's own name.
const findClassNameReads: (source: string) => Array<ClassNameRead> = (
  source: string,
): Array<ClassNameRead> => {
  const code: string = withoutComments(source);
  const lines: Array<string> = source.split("\n");
  const patterns: Array<RegExp> = [MODEL_TYPE_NAME, CONSTRUCTOR_NAME];

  for (const match of code.matchAll(MODEL_IMPORT)) {
    patterns.push(new RegExp(`(?<![\\w.$])${match[1]}\\??\\.name\\b`));
  }

  const reads: Array<ClassNameRead> = [];

  code.split("\n").forEach((line: string, index: number): void => {
    const isRead: boolean = patterns.some((pattern: RegExp): boolean => {
      return pattern.test(line);
    });

    if (isRead) {
      reads.push({ line: index + 1, text: (lines[index] || "").trim() });
    }
  });

  return reads;
};

const readsIn: (source: string) => Array<string> = (
  source: string,
): Array<string> => {
  return findClassNameReads(source).map((read: ClassNameRead): string => {
    return `${read.line}: ${read.text}`;
  });
};

// Every browser module: what the scan roots hold, tests left out.
const listBrowserModules: () => Array<string> = (): Array<string> => {
  const roots: Array<string> = [
    ...listScanRoots(REPOSITORY_ROOT),
    ...["Types", "Utils", "Models"].map((folder: string): string => {
      return path.join(REPOSITORY_ROOT, "packages", "Common", folder);
    }),
  ];

  return roots
    .flatMap((root: string): Array<string> => {
      return listSourceFiles(root);
    })
    .filter((file: string): boolean => {
      return !TEST_FILE.test(file);
    });
};

describe("the detector finds every way a class's own name is read", () => {
  test.each([
    [
      "a subscription's model, as Realtime asked for its room",
      "modelName: listenToModelEvent.modelType.name,",
    ],
    ["a list of kinds, as a live list keyed them", "return modelType.name;"],
    [
      "a model type that may be missing",
      'const modelName: string = customFieldsModelType?.name || "";',
    ],
    [
      "a prop's model type",
      "const sourceModelName: string = props.sourceDefinitionModelType.name;",
    ],
    [
      "in a saved filter's key",
      'tableId: "settings-custom-fields-" + props.modelType.name + "-table",',
    ],
    ["in a form's id", "id: `create-${props.modelType.name}-from`,"],
    ["compared with a model's name", 'metadata.modelType?.name === "User"'],
    ["through a cast", '(f.filterEntityType as any).name === "Label" &&'],
    ["an entity type", "const kind = entityType.name;"],
    ["a constructor's", "const className = value.constructor.name;"],
    ["a constructor's that may be missing", "return this.constructor?.name;"],
  ])("%s", (_name: string, source: string) => {
    expect(readsIn(source)).toEqual([`1: ${source}`]);
  });

  test("a model class imported by name, and only such a class", () => {
    expect(
      readsIn(
        [
          'import Monitor from "../../Models/DatabaseModels/Monitor";',
          'import Log from "Common/Models/AnalyticsModels/Log";',
          'import Route from "../../Types/API/Route";',
          "const a = Monitor.name;",
          "const b = Log?.name;",
          "const c = Route.name;",
          "const d = monitor.name;",
        ].join("\n"),
      ),
    ).toEqual(["4: const a = Monitor.name;", "5: const b = Log?.name;"]);
  });

  test("leaves alone a table's name, a record's name, and what a comment says", () => {
    expect(
      readsIn(
        [
          'import Monitor from "../../Models/DatabaseModels/Monitor";',
          "const a = new props.modelType().tableName;",
          "const b = model.tableName;",
          "const c = props.name + user.name + field.name + monitor.name;",
          "const d = props.modelTypeName;",
          "// props.modelType.name was read here once",
          "/*",
          " * Monitor.name is varchar(100), and value.constructor.name is not read.",
          " */",
          'const e = "https://example.com"; // not a URL\'s comment',
        ].join("\n"),
      ),
    ).toEqual([]);
  });
});

describe("no browser module reads a class's own name", () => {
  const modules: Array<string> = listBrowserModules();

  const readsByFile: Map<string, Array<ClassNameRead>> = new Map();

  for (const file of modules) {
    const reads: Array<ClassNameRead> = findClassNameReads(
      fs.readFileSync(file, "utf8"),
    );

    if (reads.length > 0) {
      readsByFile.set(toRelativePath(REPOSITORY_ROOT, file), reads);
    }
  }

  test("the walk read every browser module", () => {
    const relative: Array<string> = modules.map((file: string): string => {
      return toRelativePath(REPOSITORY_ROOT, file);
    });

    expect(modules.length).toBeGreaterThan(2000);

    for (const expected of [
      "packages/Common/UI/Utils/Realtime.ts",
      "packages/Common/UI/Components/ModelTable/ModelTable.tsx",
      "packages/Common/Types/ObjectID.ts",
      "packages/Common/Utils/DeveloperDocs/CliResources.ts",
      "packages/App/FeatureSet/Dashboard/src/Pages/Settings/Base/CustomFieldsPageBase.tsx",
      "packages/App/FeatureSet/BrowserRecorder/src/ConsoleRecorder.ts",
    ]) {
      expect(relative).toContain(expected);
    }
  });

  test("nothing reads a class's own name but where it is listed, with why", () => {
    const unexpected: Array<string> = [];

    for (const [file, reads] of readsByFile) {
      if (ALLOWED[file]) {
        continue;
      }

      for (const read of reads) {
        unexpected.push(`${file}:${read.line}: ${read.text}`);
      }
    }

    expect(unexpected).toEqual([]);
  });

  test("every listed module still reads one, so the list says no more than it must", () => {
    expect(Object.keys(ALLOWED).sort()).toEqual(
      Object.keys(ALLOWED)
        .filter((file: string): boolean => {
          return readsByFile.has(file);
        })
        .sort(),
    );
  });
});
