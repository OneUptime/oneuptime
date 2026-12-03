import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * A SERVICE'S CONSTRUCTOR CALLS ON DATABASESERVICE ONLY WHAT EVERY FAKE OF
 * DATABASESERVICE ANSWERS.
 *
 * Suites that test a service, an API or a worker without a database replace
 * DatabaseService with a fake of their own: a jest.mock of its module whose
 * factory hands back a class, or a jest.fn, of the suite's own making. A
 * service's module builds its service as it loads (`export default new
 * Service()`), so every service in a suite's import graph runs its
 * constructor over the fake, and a call to a method the fake does not have
 * fails the whole suite before it runs a test.
 *
 * In 2026-12 the log services' constructors began to call two hooks more
 * (#12202), and the suites whose fakes did not have them failed that way, one
 * after another as they were run: eighteen of them, each fixed in its own
 * fake. The two are now a getter and a method of DatabaseService that the log
 * services override (serverLogRetention, getRowsPurgedByAge), which no fake
 * needs.
 *
 * So:
 *   - a service's constructor calls, of DatabaseService's own methods, only
 *     the hooks every fake answers (CONSTRUCTOR_HOOKS). Anything new a
 *     service declares is a getter or a method of DatabaseService that it
 *     overrides;
 *   - every fake answers each of those hooks, whichever services its suite
 *     loads today: an import added anywhere can bring in one that calls it.
 *
 * Read from source, through the TypeScript syntax tree. A constructor is a
 * class's in a module of packages/Common/Server/Services, and a call is one
 * it makes as it runs (not one in a callback it hands on). A fake is the
 * factory given to a jest.mock or jest.doMock of a module path ending in
 * /DatabaseService, in a Common, App or ee test file or test helper. A
 * factory that hands back the real class (jest.requireActual) answers
 * everything, and so does jest's own automatic mock (no factory).
 */

// packages/Common/Tests/Server/Services -> the repository.
const REPOSITORY: string = path.resolve(__dirname, "../../../../..");
const SERVICES_DIRECTORY: string = "packages/Common/Server/Services";
const DATABASE_SERVICE: string = `${SERVICES_DIRECTORY}/DatabaseService.ts`;
// ee/ is not in every checkout.
const TEST_ROOTS: ReadonlyArray<string> = [
  "packages/Common/Tests",
  "packages/App/Tests",
  "ee/Tests",
];
const SOURCE_FILE: RegExp = /\.[jt]sx?$/;
const DECLARATION_FILE: RegExp = /\.d\.ts$/;
const SKIPPED_DIRECTORIES: ReadonlySet<string> = new Set([
  "node_modules",
  "build",
  "dist",
]);
// "Common/Server/Services/DatabaseService", "../../../Server/Services/DatabaseService".
const DATABASE_SERVICE_MODULE: RegExp = /(?:^|\/)DatabaseService$/;

// The methods of DatabaseService a service's constructor may call: every fake has each one.
const CONSTRUCTOR_HOOKS: ReadonlyArray<string> = [
  "hardDeleteItemsOlderThanInDays",
  "keepRowsOnDeleteByQuery",
  "setDoNotAllowDelete",
];

interface ConstructorCall {
  file: string;
  name: string;
}

interface Fake {
  // "file:line" of its jest.mock.
  where: string;
  // The names it defines.
  defined: Set<string>;
}

function read(file: string): string {
  return fs.readFileSync(path.join(REPOSITORY, file), "utf8");
}

function filesUnder(relativeDirectory: string): Array<string> {
  const directory: string = path.join(REPOSITORY, relativeDirectory);

  if (!fs.existsSync(directory)) {
    return [];
  }

  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const relative: string = path.posix.join(relativeDirectory, entry.name);

      if (entry.isDirectory()) {
        return SKIPPED_DIRECTORIES.has(entry.name) ? [] : filesUnder(relative);
      }

      return SOURCE_FILE.test(entry.name) && !DECLARATION_FILE.test(entry.name)
        ? [relative]
        : [];
    });
}

function parse(file: string, text: string): ts.SourceFile {
  let kind: ts.ScriptKind = ts.ScriptKind.TS;

  if (file.endsWith("x")) {
    kind = ts.ScriptKind.TSX;
  } else if (file.endsWith(".js")) {
    kind = ts.ScriptKind.JS;
  }

  return ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, kind);
}

// Reads `node` and what is under it; onNode answers false to leave its children unread.
function visit(node: ts.Node, onNode: (node: ts.Node) => boolean): void {
  if (!onNode(node)) {
    return;
  }

  ts.forEachChild(node, (child: ts.Node): void => {
    visit(child, onNode);
  });
}

function nameOf(node: ts.Node): string | null {
  const name: ts.Node | undefined = (node as { name?: ts.Node }).name;

  if (
    name &&
    (ts.isIdentifier(name) ||
      ts.isPrivateIdentifier(name) ||
      ts.isStringLiteral(name))
  ) {
    return name.text;
  }

  return null;
}

// The names of DatabaseService's own members: methods, accessors and fields.
function membersOfDatabaseService(text: string): Set<string> {
  const names: Set<string> = new Set();

  visit(parse(DATABASE_SERVICE, text), (node: ts.Node): boolean => {
    if (ts.isClassDeclaration(node) && node.name?.text === "DatabaseService") {
      for (const member of node.members) {
        const name: string | null = nameOf(member);

        if (name) {
          names.add(name);
        }
      }
    }

    return true;
  });

  return names;
}

/*
 * What the constructors of a module's classes call on `this` as they run, by
 * name, in order. A function inside one - a callback it hands on - runs
 * later, if at all, and is not read.
 */
function constructorCallsOf(file: string, text: string): Array<string> {
  const calls: Array<string> = [];

  visit(parse(file, text), (node: ts.Node): boolean => {
    if (!ts.isConstructorDeclaration(node) || !node.body) {
      return true;
    }

    const body: ts.Block = node.body;

    visit(body, (inner: ts.Node): boolean => {
      if (inner !== body && ts.isFunctionLike(inner)) {
        return false;
      }

      if (
        ts.isCallExpression(inner) &&
        ts.isPropertyAccessExpression(inner.expression) &&
        inner.expression.expression.kind === ts.SyntaxKind.ThisKeyword
      ) {
        calls.push(inner.expression.name.text);
      }

      return true;
    });

    return true;
  });

  return calls;
}

// Whether `node` is jest.mock(...) or jest.doMock(...) of DatabaseService's module.
function isMockOfDatabaseService(node: ts.Node): node is ts.CallExpression {
  if (
    !ts.isCallExpression(node) ||
    !ts.isPropertyAccessExpression(node.expression) ||
    !ts.isIdentifier(node.expression.expression) ||
    node.expression.expression.text !== "jest" ||
    !["mock", "doMock"].includes(node.expression.name.text)
  ) {
    return false;
  }

  const modulePath: ts.Expression | undefined = node.arguments[0];

  return Boolean(
    modulePath &&
      ts.isStringLiteralLike(modulePath) &&
      DATABASE_SERVICE_MODULE.test(modulePath.text),
  );
}

/*
 * The fakes of DatabaseService a module makes: where each is, and the names
 * it defines - a class's members, an object's properties, a property it
 * assigns.
 */
function fakesIn(file: string, text: string): Array<Fake> {
  const source: ts.SourceFile = parse(file, text);
  const fakes: Array<Fake> = [];

  visit(source, (node: ts.Node): boolean => {
    if (!isMockOfDatabaseService(node)) {
      return true;
    }

    const factory: ts.Expression | undefined = node.arguments[1];

    // No factory: jest's automatic mock, with every method of the class.
    if (!factory || factory.getText(source).includes("requireActual")) {
      return true;
    }

    const defined: Set<string> = new Set();

    visit(factory, (inner: ts.Node): boolean => {
      if (
        ts.isMethodDeclaration(inner) ||
        ts.isPropertyDeclaration(inner) ||
        ts.isGetAccessorDeclaration(inner) ||
        ts.isPropertyAssignment(inner) ||
        ts.isShorthandPropertyAssignment(inner)
      ) {
        const name: string | null = nameOf(inner);

        if (name) {
          defined.add(name);
        }
      }

      if (
        ts.isBinaryExpression(inner) &&
        inner.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
        ts.isPropertyAccessExpression(inner.left)
      ) {
        defined.add(inner.left.name.text);
      }

      return true;
    });

    const line: number =
      source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;

    fakes.push({ where: `${file}:${line}`, defined: defined });

    return true;
  });

  return fakes;
}

// "file:line: the hooks it lacks", for each fake that lacks any.
function missingHooksOf(fakes: Array<Fake>): Array<string> {
  return fakes.flatMap((fake: Fake): Array<string> => {
    const missing: Array<string> = CONSTRUCTOR_HOOKS.filter(
      (hook: string): boolean => {
        return !fake.defined.has(hook);
      },
    );

    return missing.length > 0 ? [`${fake.where}: ${missing.join(", ")}`] : [];
  });
}

const DATABASE_SERVICE_MEMBERS: Set<string> = membersOfDatabaseService(
  read(DATABASE_SERVICE),
);

// Each call a service's constructor makes to a method of DatabaseService.
const CONSTRUCTOR_CALLS: Array<ConstructorCall> = filesUnder(SERVICES_DIRECTORY)
  .filter((file: string): boolean => {
    return file !== DATABASE_SERVICE;
  })
  .flatMap((file: string): Array<ConstructorCall> => {
    const text: string = read(file);

    if (!text.includes("constructor")) {
      return [];
    }

    return constructorCallsOf(file, text)
      .filter((name: string): boolean => {
        return DATABASE_SERVICE_MEMBERS.has(name);
      })
      .map((name: string): ConstructorCall => {
        return { file: file, name: name };
      });
  });

const FAKES: Array<Fake> = TEST_ROOTS.flatMap(filesUnder).flatMap(
  (file: string): Array<Fake> => {
    const text: string = read(file);

    if (!text.includes("DatabaseService") || !text.includes("jest.")) {
      return [];
    }

    return fakesIn(file, text);
  },
);

describe("a service's constructor and DatabaseService's fakes", () => {
  test("each hook is a method of DatabaseService", () => {
    expect(
      CONSTRUCTOR_HOOKS.filter((hook: string): boolean => {
        return !DATABASE_SERVICE_MEMBERS.has(hook);
      }),
    ).toEqual([]);
  });

  test("the constructors are read: most services set a window for their rows", () => {
    expect(
      CONSTRUCTOR_CALLS.filter((call: ConstructorCall): boolean => {
        return call.name === "hardDeleteItemsOlderThanInDays";
      }).length,
    ).toBeGreaterThan(100);
  });

  test("a service's constructor calls no other method of DatabaseService", () => {
    expect(
      CONSTRUCTOR_CALLS.filter((call: ConstructorCall): boolean => {
        return !CONSTRUCTOR_HOOKS.includes(call.name);
      }).map((call: ConstructorCall): string => {
        return `${call.file}: this.${call.name}(...)`;
      }),
    ).toEqual([]);
  });

  test("the fakes are found", () => {
    expect(FAKES.length).toBeGreaterThan(20);
    expect(
      FAKES.map((fake: Fake): string => {
        return fake.where.split(":")[0]!;
      }),
    ).toEqual(
      expect.arrayContaining([
        "packages/Common/Tests/Server/API/BaseAPI.test.ts",
        "packages/Common/Tests/Server/TestingUtils/WebAuthnServiceMocks.ts",
        "packages/App/Tests/FeatureSet/Identity/MobilePasskeyHttpIntegration.test.ts",
      ]),
    );
  });

  test("every fake answers each hook", () => {
    expect(missingHooksOf(FAKES)).toEqual([]);
  });
});

describe("the guard itself", () => {
  test("reads the calls a constructor makes as it runs, not those of a callback it hands on, nor a method's", () => {
    expect(
      constructorCallsOf(
        "FixtureService.ts",
        [
          "export class Service extends DatabaseService<Model> {",
          "  public constructor() {",
          "    super(Model);",
          "    if (IsBillingEnabled) {",
          '      this.hardDeleteItemsOlderThanInDays("createdAt", 3);',
          "    }",
          "    this.declareSomethingNew(LogRetentionKind.RunLogs);",
          "    this.keepRowsOnDeleteByQuery(() => {",
          "      return this.findBy({});",
          "    });",
          "  }",
          "  public async later(): Promise<void> {",
          "    this.setDoNotAllowDelete(true);",
          "  }",
          "}",
        ].join("\n"),
      ),
    ).toEqual([
      "hardDeleteItemsOlderThanInDays",
      "declareSomethingNew",
      "keepRowsOnDeleteByQuery",
    ]);
  });

  test("reads what a fake defines - a class's methods, a jest.fn's object, a prototype's assignment - and which hooks it lacks", () => {
    const fakes: Array<Fake> = fakesIn(
      "Fixture.test.ts",
      [
        'jest.mock("../../../Server/Services/DatabaseService", () => {',
        "  return {",
        "    __esModule: true,",
        "    default: class {",
        "      public hardDeleteItemsOlderThanInDays(): void {}",
        "      public setDoNotAllowDelete(): void {}",
        "    },",
        "  };",
        "});",
        'jest.mock("Common/Server/Services/DatabaseService", () => {',
        "  return jest.fn().mockImplementation(() => {",
        "    return { keepRowsOnDeleteByQuery: jest.fn() };",
        "  });",
        "});",
        "jest.doMock(",
        '  "Common/Server/Services/DatabaseService",',
        "  () => {",
        "    const Fake = jest.fn();",
        "    Fake.prototype.hardDeleteItemsOlderThanInDays = jest.fn();",
        "    Fake.prototype.keepRowsOnDeleteByQuery = jest.fn();",
        "    Fake.prototype.setDoNotAllowDelete = jest.fn();",
        "    return Fake;",
        "  },",
        ");",
        // Not DatabaseService's fakes: another module, the real class, jest's own mock.
        'jest.mock("Common/Server/Services/AnalyticsDatabaseService", () => {',
        "  return { default: class {} };",
        "});",
        'jest.mock("Common/Server/Services/DatabaseService", () => {',
        '  return jest.requireActual("Common/Server/Services/DatabaseService");',
        "});",
        'jest.mock("Common/Server/Services/DatabaseService");',
      ].join("\n"),
    );

    expect(missingHooksOf(fakes)).toEqual([
      "Fixture.test.ts:1: keepRowsOnDeleteByQuery",
      "Fixture.test.ts:10: hardDeleteItemsOlderThanInDays, setDoNotAllowDelete",
    ]);
    expect(fakes.length).toBe(3);
  });
});
