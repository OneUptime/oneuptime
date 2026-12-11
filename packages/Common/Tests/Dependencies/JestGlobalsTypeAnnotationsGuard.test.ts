import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import ts from "typescript";

/*
 * A SPY'S OR A MOCK'S TYPE IS THE ONE @jest/globals GIVES IT (#8598, #9725, #13510).
 *
 * jest transpiles tests without a type check, so a test that annotates a spy
 * or a mock with a type that is not what jest.spyOn or jest.fn returns passes
 * its suite, and `npm run compile-tests` (Common) or `npm run compile` (App)
 * turns red for every branch merged with main: seven suites at once on
 * 2026-11-15 (IncomingRequestSecretGate, IncomingRequestSecretPolicy,
 * IncomingRequestSecretService, OnCallPolicyRunFailedStepRecovery,
 * SloReleaseCheckMeasurement, SloRequestCounting, AdminProjectChangePlan;
 * #8597), two more on 2026-11-19 (DeviceMonitorsCardKinds,
 * DataverseEntitySets; #9725). In a test that imports `jest` from
 * "@jest/globals", what a type written `jest.X` names depends on the jest its
 * package runs:
 *
 *   - jest 29 or later (Common, App and ee, since #13510): @jest/globals exports
 *     `jest` as a type namespace too, of jest-mock's types - the ones
 *     jest.spyOn and jest.fn return. `jest.X` is that type, and @types/jest's
 *     spellings, which compiled on jest 28, do not:
 *       - jest.SpyInstance, and any other member @jest/globals' namespace
 *         lacks (MockInstance, MockedFn, ...), is TS2694. A spy is
 *         `jest.Spied<typeof X.method>`;
 *       - jest.Mock<ReturnType, Arguments> is TS2707, and jest.Mock<R> of a
 *         type that is not a function's is TS2344: jest.Mock takes the mocked
 *         function's type, `jest.Mock<(...args: Arguments) => ReturnType>`, as
 *         jest.MockedFunction, jest.Spied and jest.SpiedFunction do.
 *     A bare jest.Mock compiles, as a mock of an unknown function: where a
 *     test hands such a mock a value, jest.fn<FunctionType>() and
 *     jest.mocked(f) say what it mocks.
 *   - jest 28 (ee's until it moved to jest 29 too; no package read here runs
 *     it now, and a package that locks it gets this rule): @jest/globals
 *     exports only the value, so `jest.X` is still @types/jest's global
 *     namespace, which disagrees with jest-mock's spies and mocks:
 *     jest.SpiedFunction<...> is not what jest.spyOn returns, @types/jest's
 *     jest.Mock<T> takes the mock's return type, so jest.Mock<(rows) => void>
 *     is a mock that returns a function, and a bare jest.Mock is not what
 *     jest.fn returns (a cast, `jest.fn() as never`, compiles and is let
 *     through). There, jest-mock's own SpyInstance and Mock, imported from
 *     "jest-mock", are written instead.
 *
 * A test that imports `jest` under another name has @types/jest's `jest.X`
 * beside @jest/globals' values on any version: it writes its types under the
 * name it imported.
 *
 * This reads every test file under packages/Common/Tests, packages/App/Tests,
 * packages/App/FeatureSet/MCP/Tests and ee/Tests (when the checkout has ee/;
 * CI's Common jobs remove it), each with the rule of the @jest/globals its
 * package has locked, and fails on each annotation the rule refuses, with its
 * file and line. @jest/globals' namespace is read from the one Common has
 * installed, so the rule follows jest's own list of types. The rule is shown
 * to be real below: compiled with each jest's own typings, the shapes it
 * refuses fail tsc and the ones it accepts compile.
 */

const REPOSITORY: string = path.resolve(__dirname, "..", "..", "..", "..");
const COMMON: string = path.join(REPOSITORY, "packages", "Common");
const EE: string = path.join(REPOSITORY, "ee");

interface ScannedPackage {
  directory: string;
  testDirectories: ReadonlyArray<string>;
}

const SCANNED_PACKAGES: ReadonlyArray<ScannedPackage> = [
  { directory: "packages/Common", testDirectories: ["packages/Common/Tests"] },
  {
    directory: "packages/App",
    testDirectories: [
      "packages/App/Tests",
      "packages/App/FeatureSet/MCP/Tests",
    ],
  },
  { directory: "ee", testDirectories: ["ee/Tests"] },
];

const SKIPPED_FOLDERS: ReadonlySet<string> = new Set(["node_modules", "build"]);

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;

const FUNCTION_OR_CLASS_CONSTRAINT: RegExp = /\b(FunctionLike|ClassLike)\b/;

// A member of @jest/globals' `jest` type namespace, as its declaration file declares it.
export interface NamespaceMember {
  typeParameters: number;
  requiredTypeParameters: number;
  // Its type parameter is a function's or a class's type: jest.Mock<T extends FunctionLike>.
  takesAFunctionOrClass: boolean;
}

export type JestNamespace = ReadonlyMap<string, NamespaceMember>;

// The `jest` type namespace an @jest/globals declaration file declares, or null where it declares only the value.
export function readJestNamespace(declarations: string): JestNamespace | null {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    "index.d.ts",
    declarations,
    ts.ScriptTarget.Latest,
    true,
  );
  let namespace: Map<string, NamespaceMember> | null = null;

  for (const statement of sourceFile.statements) {
    if (
      !ts.isModuleDeclaration(statement) ||
      !ts.isIdentifier(statement.name) ||
      statement.name.text !== "jest" ||
      !statement.body ||
      !ts.isModuleBlock(statement.body)
    ) {
      continue;
    }

    namespace = namespace || new Map();

    for (const member of statement.body.statements) {
      if (
        !ts.isTypeAliasDeclaration(member) &&
        !ts.isInterfaceDeclaration(member)
      ) {
        continue;
      }

      const parameters: ReadonlyArray<ts.TypeParameterDeclaration> =
        member.typeParameters || [];

      namespace.set(member.name.text, {
        typeParameters: parameters.length,
        requiredTypeParameters: parameters.filter(
          (parameter: ts.TypeParameterDeclaration): boolean => {
            return !parameter.default;
          },
        ).length,
        takesAFunctionOrClass: Boolean(
          parameters[0]?.constraint &&
            FUNCTION_OR_CLASS_CONSTRAINT.test(
              parameters[0].constraint.getText(sourceFile),
            ),
        ),
      });
    }
  }

  return namespace;
}

// The local name `jest` is imported under from "@jest/globals", if it is.
function jestImportedAs(sourceFile: ts.SourceFile): string | null {
  for (const statement of sourceFile.statements) {
    if (
      !ts.isImportDeclaration(statement) ||
      !ts.isStringLiteral(statement.moduleSpecifier) ||
      statement.moduleSpecifier.text !== "@jest/globals"
    ) {
      continue;
    }

    const bindings: ts.NamedImportBindings | undefined =
      statement.importClause?.namedBindings;

    if (!bindings || !ts.isNamedImports(bindings)) {
      continue;
    }

    for (const element of bindings.elements) {
      if ((element.propertyName || element.name).text === "jest") {
        return element.name.text;
      }
    }
  }

  return null;
}

// Whether a type argument is a function's type: `(rows) => ...` or `typeof f`.
function isFunctionType(node: ts.TypeNode | undefined): boolean {
  if (!node) {
    return false;
  }

  if (ts.isParenthesizedTypeNode(node)) {
    return isFunctionType(node.type);
  }

  return ts.isFunctionTypeNode(node) || ts.isTypeQueryNode(node);
}

const NOT_FUNCTION_GENERICS: ReadonlySet<string> = new Set([
  "Promise",
  "Array",
  "ReadonlyArray",
  "Record",
  "Map",
  "Set",
  "Partial",
  "Pick",
  "Omit",
]);

/*
 * Whether a type argument is surely neither a function's nor a class's type,
 * as @types/jest's jest.Mock<ReturnType> is written: a keyword, a literal, an
 * array, a tuple, an object type without a call signature, a Promise. A name
 * (a type alias, an interface) may be either, and is left to tsc.
 */
function isSurelyNotAFunction(node: ts.TypeNode): boolean {
  if (ts.isParenthesizedTypeNode(node)) {
    return isSurelyNotAFunction(node.type);
  }

  if (ts.isUnionTypeNode(node)) {
    return node.types.every(isSurelyNotAFunction);
  }

  if (ts.isTypeReferenceNode(node)) {
    return (
      ts.isIdentifier(node.typeName) &&
      NOT_FUNCTION_GENERICS.has(node.typeName.text)
    );
  }

  if (ts.isTypeLiteralNode(node)) {
    return !node.members.some((member: ts.TypeElement): boolean => {
      return (
        ts.isCallSignatureDeclaration(member) ||
        ts.isConstructSignatureDeclaration(member)
      );
    });
  }

  return (
    ts.isLiteralTypeNode(node) ||
    ts.isArrayTypeNode(node) ||
    ts.isTupleTypeNode(node) ||
    [
      ts.SyntaxKind.VoidKeyword,
      ts.SyntaxKind.StringKeyword,
      ts.SyntaxKind.NumberKeyword,
      ts.SyntaxKind.BooleanKeyword,
      ts.SyntaxKind.BigIntKeyword,
      ts.SyntaxKind.SymbolKeyword,
      ts.SyntaxKind.ObjectKeyword,
      ts.SyntaxKind.UndefinedKeyword,
      ts.SyntaxKind.NullKeyword,
      ts.SyntaxKind.UnknownKeyword,
    ].includes(node.kind)
  );
}

/*
 * Whether a value is jest.fn() as it is: a call of `<jest>.fn`, or of a
 * method chained on one (`jest.fn().mockReturnValue(1)`, which returns the
 * same mock). A cast (`jest.fn() as never`) is not one.
 */
function isUncastJestFn(
  node: ts.Expression | undefined,
  jestName: string,
): boolean {
  let current: ts.Expression | undefined = node;

  while (current && ts.isParenthesizedExpression(current)) {
    current = current.expression;
  }

  while (current && ts.isCallExpression(current)) {
    const callee: ts.Expression = current.expression;

    if (!ts.isPropertyAccessExpression(callee)) {
      return false;
    }

    if (
      ts.isIdentifier(callee.expression) &&
      callee.expression.text === jestName &&
      callee.name.text === "fn"
    ) {
      return true;
    }

    current = callee.expression;
  }

  return false;
}

// What to write instead of an @types/jest type @jest/globals' namespace has no member for.
const INSTEAD: Readonly<Record<string, string>> = {
  SpyInstance: "jest.Spied<typeof X.method>, the type jest.spyOn returns",
  MockInstance:
    "jest.Mock<FunctionType> for a mock, jest.Spied<typeof X.method> for a spy",
  MockedFn: "jest.MockedFunction<typeof f>",
};

/*
 * Each annotation the rule refuses in `source`, as "<label>:<line> <what to
 * write>". `namespace` is @jest/globals' `jest` type namespace on the jest
 * the file's package runs, null on a jest whose @jest/globals has none.
 */
export function findJestTypeTraps(
  label: string,
  source: string,
  namespace: JestNamespace | null,
): Array<string> {
  if (!source.includes("@jest/globals")) {
    return [];
  }

  const sourceFile: ts.SourceFile = ts.createSourceFile(
    label,
    source,
    ts.ScriptTarget.Latest,
    true,
    label.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );

  /*
   * Only a file that imports `jest` from @jest/globals: with the global
   * `jest`, jest.spyOn and jest.SpyInstance are both @types/jest's.
   */
  const jestName: string | null = jestImportedAs(sourceFile);

  if (!jestName) {
    return [];
  }

  const found: Array<string> = [];

  const lineOf: (node: ts.Node) => number = (node: ts.Node): number => {
    return (
      sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line +
      1
    );
  };

  // jest 29 and later: `<jestName>.X` is @jest/globals' type.
  const checkNamespaceType: (
    node: ts.TypeReferenceNode,
    member: string,
    available: JestNamespace,
  ) => void = (
    node: ts.TypeReferenceNode,
    member: string,
    available: JestNamespace,
  ): void => {
    const written: string = `${jestName}.${member}`;
    const declared: NamespaceMember | undefined = available.get(member);
    const typeArguments: ReadonlyArray<ts.TypeNode> = node.typeArguments || [];

    if (!declared) {
      found.push(
        `${label}:${lineOf(node)} ${written} - @jest/globals' jest namespace has no ${member}: write ${
          INSTEAD[member] ||
          `one of its types (${Array.from(available.keys()).join(", ")})`
        }`,
      );
    } else if (typeArguments.length > declared.typeParameters) {
      found.push(
        `${label}:${lineOf(node)} ${written}<${typeArguments.length} type arguments> - @types/jest's <ReturnType, Arguments>: write ${written}<(...args: Arguments) => ReturnType>`,
      );
    } else if (typeArguments.length < declared.requiredTypeParameters) {
      found.push(
        `${label}:${lineOf(node)} ${written} - give it the type it stands for: ${written}<typeof X>`,
      );
    } else if (
      declared.takesAFunctionOrClass &&
      typeArguments[0] &&
      isSurelyNotAFunction(typeArguments[0])
    ) {
      found.push(
        `${label}:${lineOf(node)} ${written}<${typeArguments[0].getText(sourceFile)}> - ${written} takes the mocked function's type, not its return type: ${written}<(...args: Arguments) => ReturnType>`,
      );
    }
  };

  // jest 28: `jest.X` is @types/jest's, beside jest-mock's spies and mocks.
  const checkGlobalType: (
    node: ts.TypeReferenceNode,
    member: string,
  ) => void = (node: ts.TypeReferenceNode, member: string): void => {
    if (member === "SpiedFunction") {
      found.push(
        `${label}:${lineOf(node)} jest.SpiedFunction<...> - write SpyInstance<...> from "jest-mock": jest.spyOn from @jest/globals returns it`,
      );
    } else if (member === "Mock" && isFunctionType(node.typeArguments?.[0])) {
      found.push(
        `${label}:${lineOf(node)} jest.Mock<function> - write Mock<function> from "jest-mock": @types/jest's jest.Mock takes the mock's return type`,
      );
    } else if (
      member === "Mock" &&
      ts.isVariableDeclaration(node.parent) &&
      node.parent.type === node &&
      isUncastJestFn(node.parent.initializer, jestName)
    ) {
      found.push(
        `${label}:${lineOf(node)} jest.Mock = jest.fn() - write Mock<function> from "jest-mock": jest.fn from @jest/globals returns it`,
      );
    }
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isTypeReferenceNode(node) &&
      ts.isQualifiedName(node.typeName) &&
      ts.isIdentifier(node.typeName.left)
    ) {
      const qualifier: string = node.typeName.left.text;
      const member: string = node.typeName.right.text;

      if (namespace && qualifier === jestName) {
        checkNamespaceType(node, member, namespace);
      } else if (namespace && qualifier === "jest") {
        found.push(
          `${label}:${lineOf(node)} jest.${member} - jest is imported as ${jestName}: write ${jestName}.${member}, @jest/globals' type, not @types/jest's`,
        );
      } else if (!namespace && qualifier === "jest") {
        checkGlobalType(node, member);
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return found;
}

function testFilesUnder(directory: string): Array<string> {
  if (!fs.existsSync(directory)) {
    return [];
  }

  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (!SKIPPED_FOLDERS.has(entry.name)) {
        files.push(...testFilesUnder(full));
      }
    } else if (TYPESCRIPT_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
}

// The version of @jest/globals a package has locked, from its package-lock.json.
function lockedJestGlobals(packageDirectory: string): string | null {
  const lockFile: string = path.join(
    REPOSITORY,
    packageDirectory,
    "package-lock.json",
  );

  if (!fs.existsSync(lockFile)) {
    return null;
  }

  const lock: {
    packages?: Record<string, { version?: string } | undefined>;
  } = JSON.parse(fs.readFileSync(lockFile, "utf8"));

  return lock.packages?.["node_modules/@jest/globals"]?.version || null;
}

const majorOf: (version: string) => number = (version: string): number => {
  return Number(version.split(".")[0]);
};

// The @jest/globals a package has installed: its directory, if node_modules has it.
function installedJestGlobals(packageDirectory: string): string | null {
  const directory: string = path.join(
    packageDirectory,
    "node_modules",
    "@jest",
    "globals",
  );

  return fs.existsSync(path.join(directory, "package.json")) ? directory : null;
}

const COMMON_JEST_GLOBALS: string = installedJestGlobals(COMMON) as string;

const COMMON_NAMESPACE: JestNamespace | null = readJestNamespace(
  fs.readFileSync(
    path.join(COMMON_JEST_GLOBALS, "build", "index.d.ts"),
    "utf8",
  ),
);

const COMMON_JEST_MAJOR: number = majorOf(
  JSON.parse(
    fs.readFileSync(path.join(COMMON_JEST_GLOBALS, "package.json"), "utf8"),
  ).version,
);

/*
 * The namespace `jest.X` names in the tests of a package that locks
 * @jest/globals `locked`: Common's, on the same major of jest; none on jest
 * 28, whose @jest/globals declares only the value, so its tests get jest 28's
 * rule.
 */
function namespaceForLockedJestGlobals(
  locked: string,
  packageDirectory: string,
): JestNamespace | null {
  if (majorOf(locked) === COMMON_JEST_MAJOR) {
    return COMMON_NAMESPACE;
  }

  if (majorOf(locked) < 29) {
    return null;
  }

  throw new Error(
    `${packageDirectory} locks @jest/globals ${locked}, Common has jest ${COMMON_JEST_MAJOR}: read its own namespace for its tests`,
  );
}

// The namespace `jest.X` names in a package's tests, by the @jest/globals its package-lock.json locks.
function namespaceOfPackage(packageDirectory: string): JestNamespace | null {
  const locked: string | null = lockedJestGlobals(packageDirectory);

  if (!locked) {
    throw new Error(
      `${packageDirectory}/package-lock.json locks no @jest/globals: which jest its tests run on is unknown`,
    );
  }

  return namespaceForLockedJestGlobals(locked, packageDirectory);
}

const NAMESPACE_29: JestNamespace = COMMON_NAMESPACE || new Map();

const IMPORTS_JEST: string =
  'import { describe, expect, jest, test } from "@jest/globals";\n';

describe("@jest/globals' jest type namespace, as Common has it installed", () => {
  test("is there, with the types jest.spyOn and jest.fn return", () => {
    expect(COMMON_JEST_MAJOR).toBeGreaterThanOrEqual(29);
    expect(COMMON_NAMESPACE).not.toBeNull();
    expect(Array.from(NAMESPACE_29.keys())).toEqual(
      expect.arrayContaining([
        "Mock",
        "Mocked",
        "MockedFunction",
        "Spied",
        "SpiedFunction",
      ]),
    );
    expect(NAMESPACE_29.has("SpyInstance")).toBe(false);
    expect(NAMESPACE_29.get("Mock")).toEqual({
      typeParameters: 1,
      requiredTypeParameters: 0,
      takesAFunctionOrClass: true,
    });
  });

  test("is told from a declaration file with none, as jest 28's", () => {
    expect(
      readJestNamespace(
        "import type { Jest } from '@jest/environment';\nexport declare const jest: Jest;\n",
      ),
    ).toBeNull();
  });

  test("is the one the packages scanned run on", () => {
    expect(namespaceOfPackage("packages/Common")).toBe(COMMON_NAMESPACE);
    expect(namespaceOfPackage("packages/App")).toBe(COMMON_NAMESPACE);
  });

  test("is the one ee's tests run on, since ee moved to jest 29 too (#13510)", () => {
    if (!fs.existsSync(path.join(EE, "package-lock.json"))) {
      return; // No ee/ in this checkout (CI's Common jobs remove it): nothing of it is scanned.
    }

    expect(majorOf(lockedJestGlobals("ee") as string)).toBe(COMMON_JEST_MAJOR);
    expect(namespaceOfPackage("ee")).toBe(COMMON_NAMESPACE);
  });
});

describe("the rule a package's tests get, by the @jest/globals it locks", () => {
  test("jest 29's where it locks Common's major: @jest/globals' namespace", () => {
    expect(
      namespaceForLockedJestGlobals(`${COMMON_JEST_MAJOR}.7.0`, "ee"),
    ).toBe(COMMON_NAMESPACE);
  });

  test("jest 28's where it locks jest 28, whose @jest/globals has no namespace", () => {
    expect(namespaceForLockedJestGlobals("28.1.3", "packages/Home")).toBeNull();
  });

  test("none where it locks a later jest than Common's: its namespace is not the one read here", () => {
    expect(() => {
      return namespaceForLockedJestGlobals(
        `${COMMON_JEST_MAJOR + 1}.0.0`,
        "packages/Next",
      );
    }).toThrow(
      `packages/Next locks @jest/globals ${COMMON_JEST_MAJOR + 1}.0.0, Common has jest ${COMMON_JEST_MAJOR}: read its own namespace for its tests`,
    );
  });
});

describe("on jest 29, the rule, on @types/jest's spellings", () => {
  test("refuses jest.SpyInstance, bare or given types, and says what to write", () => {
    expect(
      findJestTypeTraps(
        "Gate.test.ts",
        IMPORTS_JEST +
          "let getMonitor: jest.SpyInstance;\n" +
          "let post: jest.SpyInstance<Promise<void>, [string]>;\n",
        NAMESPACE_29,
      ),
    ).toEqual([
      "Gate.test.ts:2 jest.SpyInstance - @jest/globals' jest namespace has no SpyInstance: write jest.Spied<typeof X.method>, the type jest.spyOn returns",
      "Gate.test.ts:3 jest.SpyInstance - @jest/globals' jest namespace has no SpyInstance: write jest.Spied<typeof X.method>, the type jest.spyOn returns",
    ]);
  });

  test("refuses one written over several lines, inside another type, or in a cast", () => {
    expect(
      findJestTypeTraps(
        "Counting.test.ts",
        IMPORTS_JEST +
          "let isTracked: jest.SpyInstance<\n" +
          "  boolean,\n" +
          "  [string]\n" +
          ">;\n" +
          "const spies: Array<jest.SpyInstance> = [];\n" +
          'const spy: unknown = jest.spyOn(Store, "read") as unknown as jest.SpyInstance;\n',
        NAMESPACE_29,
      ).map((problem: string): string => {
        return problem.split(" ")[0] as string;
      }),
    ).toEqual([
      "Counting.test.ts:2",
      "Counting.test.ts:6",
      "Counting.test.ts:7",
    ]);
  });

  test("refuses @types/jest's jest.Mock<ReturnType, Arguments> and jest.Mock<ReturnType>", () => {
    expect(
      findJestTypeTraps(
        "Recovery.test.ts",
        IMPORTS_JEST +
          "type RepositoryUpdate = jest.Mock<Promise<{ affected: number }>, [Where]>;\n" +
          "const save: jest.Mock<Promise<void>> = jest.fn();\n" +
          "const count: jest.Mock<number> = jest.fn();\n" +
          "const done: jest.Mock<void> = jest.fn();\n" +
          "const rows: jest.Mock<Array<Row>> = jest.fn();\n" +
          "const spied: jest.SpiedFunction<string> = spy;\n",
        NAMESPACE_29,
      ),
    ).toEqual([
      "Recovery.test.ts:2 jest.Mock<2 type arguments> - @types/jest's <ReturnType, Arguments>: write jest.Mock<(...args: Arguments) => ReturnType>",
      "Recovery.test.ts:3 jest.Mock<Promise<void>> - jest.Mock takes the mocked function's type, not its return type: jest.Mock<(...args: Arguments) => ReturnType>",
      "Recovery.test.ts:4 jest.Mock<number> - jest.Mock takes the mocked function's type, not its return type: jest.Mock<(...args: Arguments) => ReturnType>",
      "Recovery.test.ts:5 jest.Mock<void> - jest.Mock takes the mocked function's type, not its return type: jest.Mock<(...args: Arguments) => ReturnType>",
      "Recovery.test.ts:6 jest.Mock<Array<Row>> - jest.Mock takes the mocked function's type, not its return type: jest.Mock<(...args: Arguments) => ReturnType>",
      "Recovery.test.ts:7 jest.SpiedFunction<string> - jest.SpiedFunction takes the mocked function's type, not its return type: jest.SpiedFunction<(...args: Arguments) => ReturnType>",
    ]);
  });

  test("refuses another @types/jest type the namespace has not, naming those it has", () => {
    const traps: Array<string> = findJestTypeTraps(
      "Instance.test.ts",
      IMPORTS_JEST +
        "let state: jest.MockInstance<number, [string]>;\n" +
        "let context: jest.MockContext<number, [string]>;\n",
      NAMESPACE_29,
    );

    expect(traps).toHaveLength(2);
    expect(traps[0]).toContain(
      "Instance.test.ts:2 jest.MockInstance - @jest/globals' jest namespace has no MockInstance",
    );
    expect(traps[1]).toContain("one of its types (");
    expect(traps[1]).toContain("Spied");
  });

  test("refuses a type that needs its argument written without it", () => {
    expect(
      findJestTypeTraps(
        "Bare.test.ts",
        IMPORTS_JEST + "let spy: jest.Spied;\n",
        NAMESPACE_29,
      ),
    ).toEqual([
      "Bare.test.ts:2 jest.Spied - give it the type it stands for: jest.Spied<typeof X>",
    ]);
  });

  test("refuses @types/jest's jest.X where jest is imported under another name", () => {
    expect(
      findJestTypeTraps(
        "Renamed.test.ts",
        'import { afterEach, jest as j, test } from "@jest/globals";\n' +
          "let spy: jest.SpiedFunction<typeof API.post>;\n" +
          "let instance: j.SpyInstance;\n" +
          "let right: j.Spied<typeof API.post>;\n",
        NAMESPACE_29,
      ),
    ).toEqual([
      "Renamed.test.ts:2 jest.SpiedFunction - jest is imported as j: write j.SpiedFunction, @jest/globals' type, not @types/jest's",
      "Renamed.test.ts:3 j.SpyInstance - @jest/globals' jest namespace has no SpyInstance: write jest.Spied<typeof X.method>, the type jest.spyOn returns",
    ]);
  });
});

describe("on jest 29, the rule, on what it accepts", () => {
  test("@jest/globals' own types, as jest.spyOn, jest.fn and jest.mocked return them", () => {
    expect(
      findJestTypeTraps(
        "Right.test.ts",
        IMPORTS_JEST +
          "let getMonitor: jest.Spied<typeof Cache.getMonitor>;\n" +
          "let read: jest.SpiedFunction<typeof Store.read>;\n" +
          "let now: jest.SpiedGetter<typeof Clock.now>;\n" +
          "const onChange: jest.Mock<(data: Row) => void> = jest.fn<(data: Row) => void>();\n" +
          "const load: jest.Mock<typeof loadRuns> = jest.fn<typeof loadRuns>();\n" +
          "const update: jest.Mock<((rows: Array<Row>) => void)> = jest.fn();\n" +
          "const handler: jest.Mock<Handler> = jest.fn<Handler>();\n" +
          "const onAdded: jest.Mock = jest.fn();\n" +
          "const service: jest.Mocked<typeof Service> = jest.mocked(Service);\n" +
          "const post: jest.MockedFunction<typeof API.post> = jest.mocked(API.post);\n" +
          "const Provider: jest.MockedClass<typeof MailProvider> = jest.mocked(MailProvider);\n",
        NAMESPACE_29,
      ),
    ).toEqual([]);
  });

  test("jest-mock's types imported from it, which jest.spyOn and jest.fn return too", () => {
    expect(
      findJestTypeTraps(
        "JestMock.test.ts",
        IMPORTS_JEST +
          'import { Mock, SpyInstance } from "jest-mock";\n' +
          "let getMonitor: SpyInstance<typeof Cache.getMonitor>;\n" +
          "const onChange: Mock<(data: Row) => void> = jest.fn();\n",
        NAMESPACE_29,
      ),
    ).toEqual([]);
  });

  test("a file that uses the global jest, where the types and the values are @types/jest's", () => {
    expect(
      findJestTypeTraps(
        "Global.test.ts",
        'import { describe, test } from "@jest/globals";\n' +
          'let spy: jest.SpyInstance = jest.spyOn(API, "post");\n' +
          "const onChange: jest.Mock<void, [Row]> = jest.fn();\n",
        NAMESPACE_29,
      ),
    ).toEqual([]);
  });

  test("a comment or a string that only names them", () => {
    expect(
      findJestTypeTraps(
        "Commented.test.ts",
        IMPORTS_JEST +
          "// Not jest.SpyInstance: jest.Spied<typeof X.y>.\n" +
          'const why: string = "jest.Mock<Promise<void>> takes a return type";\n',
        NAMESPACE_29,
      ),
    ).toEqual([]);
  });
});

describe("on jest 28, the rule, where jest.X is @types/jest's", () => {
  test("refuses a spy from @jest/globals annotated jest.SpiedFunction, written any of the ways it was", () => {
    expect(
      findJestTypeTraps(
        "Gate.test.ts",
        IMPORTS_JEST +
          "let getMonitor: jest.SpiedFunction<typeof Cache.getMonitor>;\n" +
          "let isTracked: jest.SpiedFunction<\n" +
          "  typeof Store.isTracked\n" +
          ">;\n" +
          "const spies: Array<jest.SpiedFunction<typeof Store.read>> = [];\n",
        null,
      ),
    ).toEqual([
      'Gate.test.ts:2 jest.SpiedFunction<...> - write SpyInstance<...> from "jest-mock": jest.spyOn from @jest/globals returns it',
      'Gate.test.ts:3 jest.SpiedFunction<...> - write SpyInstance<...> from "jest-mock": jest.spyOn from @jest/globals returns it',
      'Gate.test.ts:6 jest.SpiedFunction<...> - write SpyInstance<...> from "jest-mock": jest.spyOn from @jest/globals returns it',
    ]);
  });

  test("refuses jest.Mock given a function's type, and jest.Mock holding jest.fn() as it is (#9725)", () => {
    expect(
      findJestTypeTraps(
        "Recovery.test.ts",
        'import { afterEach, jest as j, test } from "@jest/globals";\n' +
          "const onChange: jest.Mock<(data: Row) => void> = j.fn();\n" +
          "const load: jest.Mock<typeof loadRuns> = j.fn();\n" +
          "const parenthesized: jest.Mock<((rows: Array<Row>) => void)> = j.fn();\n" +
          "const onMonitorAdded: jest.Mock = j.fn();\n" +
          "const read: jest.Mock = j.fn().mockReturnValue(1);\n" +
          "const wrapped: jest.Mock = (j.fn());\n",
        null,
      ).map((problem: string): string => {
        return problem.split(" ").slice(0, 2).join(" ");
      }),
    ).toEqual([
      "Recovery.test.ts:2 jest.Mock<function>",
      "Recovery.test.ts:3 jest.Mock<function>",
      "Recovery.test.ts:4 jest.Mock<function>",
      "Recovery.test.ts:5 jest.Mock",
      "Recovery.test.ts:6 jest.Mock",
      "Recovery.test.ts:7 jest.Mock",
    ]);
  });

  test("accepts jest-mock's own types, @types/jest's where they mean what they say, and a cast", () => {
    expect(
      findJestTypeTraps(
        "Right.test.ts",
        IMPORTS_JEST +
          'import { Mock, SpyInstance } from "jest-mock";\n' +
          "let getMonitor: SpyInstance<typeof Cache.getMonitor>;\n" +
          "const onChange: Mock<(data: Row) => void> = jest.fn();\n" +
          "const save: jest.Mock<Promise<void>> = jest.fn() as never;\n" +
          "let fetchSpy: jest.SpyInstance;\n" +
          "let post: jest.MockedFunction<typeof API.post>;\n" +
          "let later: jest.Mock;\n",
        null,
      ),
    ).toEqual([]);
  });
});

/*
 * The rule is real: compiled as compile-tests compiles a test, with Common's
 * own compiler options and a package's installed @jest/globals, jest-mock and
 * @types/jest, the shapes it refuses fail and the ones it accepts pass.
 */
function compileWith(nodeModules: string): (source: string) => Array<string> {
  return (source: string): Array<string> => {
    const directory: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "jest-globals-types-"),
    );
    const file: string = path.join(directory, "Fixture.test.ts");

    try {
      fs.writeFileSync(file, source);
      // The package's own @jest/globals, jest-mock and @types/jest, as a test of it resolves them.
      fs.symlinkSync(nodeModules, path.join(directory, "node_modules"), "dir");

      const config: ts.ParsedCommandLine = ts.parseJsonConfigFileContent(
        ts.readConfigFile(path.join(COMMON, "tsconfig.json"), ts.sys.readFile)
          .config,
        ts.sys,
        COMMON,
      );
      const program: ts.Program = ts.createProgram([file], {
        ...config.options,
        // Its own @types/jest, for the global jest.
        typeRoots: [path.join(nodeModules, "@types")],
        noEmit: true,
        // The fixture's own errors are the ones that matter, and each is reported.
        skipLibCheck: true,
      });

      return ts
        .getPreEmitDiagnostics(program)
        .filter((diagnostic: ts.Diagnostic): boolean => {
          return diagnostic.file?.fileName === file;
        })
        .map((diagnostic: ts.Diagnostic): string => {
          return `TS${diagnostic.code}`;
        });
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };
}

const FIXTURE_HEAD: string =
  'import { jest } from "@jest/globals";\n' +
  "export const store: { read: (id: string) => Promise<number> } = {\n" +
  "  read: async (): Promise<number> => {\n" +
  "    return 1;\n" +
  "  },\n" +
  "};\n";

describe("on jest 29, the rule is tsc's, not a style", () => {
  const compile: (source: string) => Array<string> = compileWith(
    path.join(COMMON, "node_modules"),
  );

  test("a spy annotated jest.SpyInstance does not compile; jest.Spied and jest.SpiedFunction do", () => {
    expect(
      compile(
        FIXTURE_HEAD +
          'export const spy: jest.SpyInstance = jest.spyOn(store, "read");\n',
      ),
    ).toContain("TS2694");
    expect(
      compile(
        FIXTURE_HEAD +
          'export const spy: jest.Spied<typeof store.read> = jest.spyOn(store, "read");\n' +
          'export const same: jest.SpiedFunction<typeof store.read> = jest.spyOn(store, "read");\n' +
          "spy.mockResolvedValue(2);\n",
      ),
    ).toEqual([]);
  }, 120000);

  test("jest.Mock<ReturnType, Arguments> and jest.Mock<ReturnType> do not compile; jest.Mock<FunctionType> does", () => {
    expect(
      compile(
        FIXTURE_HEAD +
          "export const read: jest.Mock<Promise<number>, [string]> = jest.fn();\n",
      ),
    ).toContain("TS2707");
    expect(
      compile(
        FIXTURE_HEAD +
          "export const read: jest.Mock<Promise<number>> = jest.fn();\n",
      ),
    ).toContain("TS2344");
    expect(
      compile(
        FIXTURE_HEAD +
          "export const read: jest.Mock<(...args: [string]) => Promise<number>> =\n" +
          "  jest.fn<(...args: [string]) => Promise<number>>();\n" +
          "read.mockResolvedValue(2);\n" +
          "export const bare: jest.Mock = jest.fn();\n",
      ),
    ).toEqual([]);
  }, 120000);

  test("a bare jest.Mock is a mock of an unknown function: it takes no resolved value; jest.mocked(f) does", () => {
    expect(
      compile(
        FIXTURE_HEAD +
          "export const read: jest.Mock = store.read as unknown as jest.Mock;\n" +
          "read.mockResolvedValue(2);\n",
      ),
    ).toContain("TS2345");
    expect(
      compile(
        FIXTURE_HEAD +
          "export const read: jest.MockedFunction<typeof store.read> = jest.mocked(store.read);\n" +
          "read.mockResolvedValue(2);\n",
      ),
    ).toEqual([]);
  }, 120000);

  test("@types/jest's jest.X beside jest imported under another name does not compile", () => {
    expect(
      compile(
        'import { jest as j } from "@jest/globals";\n' +
          "export const onChange: jest.Mock<(rows: Array<number>) => void> =\n" +
          "  j.fn<(rows: Array<number>) => void>();\n",
      ),
    ).toContain("TS2322");
    expect(
      compile(
        'import { jest as j } from "@jest/globals";\n' +
          "export const onChange: j.Mock<(rows: Array<number>) => void> =\n" +
          "  j.fn<(rows: Array<number>) => void>();\n",
      ),
    ).toEqual([]);
  }, 120000);
});

/*
 * On jest 28, with a jest 28 install in the checkout. It was ee's until ee
 * moved to jest 29 too (#13510); no package scanned here runs jest 28 now, so
 * this compiles with the first package under packages/ that still has it
 * installed, beside an @types/jest of 28 or 29 (packages/Home has jest 28
 * beside @types/jest 29, as ee had). CI's Common jobs install none of them,
 * and there it is skipped, as it was when it compiled with ee's.
 * Which error a refused shape gets depends on the @types/jest beside jest 28:
 * with its own 28 one, as Common had, TS2322 (lastCall); with 29's, as ee
 * had, TS2741 (withImplementation, which jest-mock 28's spies lack).
 */
const ASSIGNABILITY_ERROR: RegExp = /^TS(2322|2741)$/;

// The major of the package installed in a directory, null where none is.
function installedMajor(directory: string): number | null {
  const manifest: string = path.join(directory, "package.json");

  return fs.existsSync(manifest)
    ? majorOf(JSON.parse(fs.readFileSync(manifest, "utf8")).version)
    : null;
}

const JEST_28_NODE_MODULES: string | null = ((): string | null => {
  const packagesDirectory: string = path.join(REPOSITORY, "packages");

  for (const name of fs.readdirSync(packagesDirectory).sort()) {
    const nodeModules: string = path.join(
      packagesDirectory,
      name,
      "node_modules",
    );
    const typesJest: number | null = installedMajor(
      path.join(nodeModules, "@types", "jest"),
    );

    if (
      installedMajor(path.join(nodeModules, "@jest", "globals")) === 28 &&
      (typesJest === 28 || typesJest === 29)
    ) {
      return nodeModules;
    }
  }

  return null;
})();

const describeOnJest28: typeof describe.skip = JEST_28_NODE_MODULES
  ? describe
  : describe.skip;

describeOnJest28("on jest 28, the rule is tsc's, not a style", () => {
  const compile: (source: string) => Array<string> = compileWith(
    JEST_28_NODE_MODULES || "",
  );

  test("a spy annotated jest.SpiedFunction does not compile; jest-mock's SpyInstance does", () => {
    expect(
      compile(
        FIXTURE_HEAD +
          'export const spy: jest.SpiedFunction<typeof store.read> = jest.spyOn(store, "read");\n',
      ),
    ).toContainEqual(expect.stringMatching(ASSIGNABILITY_ERROR));
    expect(
      compile(
        FIXTURE_HEAD +
          'import { SpyInstance } from "jest-mock";\n' +
          'export const spy: SpyInstance<typeof store.read> = jest.spyOn(store, "read");\n' +
          "spy.mockResolvedValue(2);\n",
      ),
    ).toEqual([]);
  }, 120000);

  test("jest.Mock holding jest.fn() as it is does not compile; jest-mock's Mock does, and a cast does", () => {
    expect(
      compile(
        FIXTURE_HEAD + "export const onMonitorAdded: jest.Mock = jest.fn();\n",
      ),
    ).toContainEqual(expect.stringMatching(ASSIGNABILITY_ERROR));
    expect(
      compile(
        FIXTURE_HEAD +
          'import { Mock } from "jest-mock";\n' +
          "export const onMonitorAdded: Mock<() => void> = jest.fn<() => void>();\n" +
          "onMonitorAdded();\n",
      ),
    ).toEqual([]);
    expect(
      compile(
        FIXTURE_HEAD + "export const cast: jest.Mock = jest.fn() as never;\n",
      ),
    ).toEqual([]);
  }, 120000);
});

describe("the repository's tests", () => {
  const scanned: Array<{ file: string; traps: Array<string> }> =
    SCANNED_PACKAGES.flatMap(
      (
        scannedPackage: ScannedPackage,
      ): Array<{ file: string; traps: Array<string> }> => {
        const files: Array<string> = scannedPackage.testDirectories.flatMap(
          (directory: string): Array<string> => {
            return testFilesUnder(path.join(REPOSITORY, directory));
          },
        );

        if (files.length === 0) {
          return [];
        }

        const namespace: JestNamespace | null = namespaceOfPackage(
          scannedPackage.directory,
        );

        return files.map(
          (file: string): { file: string; traps: Array<string> } => {
            const label: string = path
              .relative(REPOSITORY, file)
              .split(path.sep)
              .join("/");

            return {
              file: label,
              traps: findJestTypeTraps(
                label,
                fs.readFileSync(file, "utf8"),
                namespace,
              ),
            };
          },
        );
      },
    );

  test("are read: thousands of test files, Common's and App's", () => {
    expect(scanned.length).toBeGreaterThan(5000);
    expect(
      scanned.some((entry: { file: string }): boolean => {
        return entry.file.startsWith("packages/App/Tests/");
      }),
    ).toBe(true);
    expect(
      scanned.some((entry: { file: string }): boolean => {
        return entry.file.startsWith("packages/App/FeatureSet/MCP/Tests/");
      }),
    ).toBe(true);
  });

  test("annotate every spy and mock from @jest/globals with the type its jest gives it", () => {
    expect(
      scanned.flatMap((entry: { traps: Array<string> }): Array<string> => {
        return entry.traps;
      }),
    ).toEqual([]);
  });
});
