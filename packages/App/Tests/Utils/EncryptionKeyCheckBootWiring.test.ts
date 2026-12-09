import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * Where the App and the migrate Job check ENCRYPTION_SECRET against the
 * database (#12874), pinned from the source.
 *
 * InstanceEncryptionKeyCheckService.checkAtBoot stops a process whose
 * ENCRYPTION_SECRET does not read the key check the database keeps, so
 * nothing is written with the wrong key. That holds only if it runs:
 *
 *   - once, right after Postgres connects (connect() runs the migrations,
 *     so the check's table is there);
 *   - before anything reads or writes a stored credential, signs a token
 *     or starts a worker: the token signing key, the cache, the enterprise
 *     module, the HTTP server, every feature set - and, in the migrate Job,
 *     the data migrations;
 *   - unconditionally, where a refusal fails the boot: in App/Index.ts, the
 *     boot's try block, whose catch rethrows; in App/Migrate.ts, migrate(),
 *     whose failure exits 1.
 *
 * Read with the TypeScript parser after the comments are removed, so prose
 * that narrates the order can neither satisfy nor break it. Each check is
 * also run on deliberately broken copies, to show it fails.
 */

const APP_ROOT: string = path.join(__dirname, "../..");

const CHECK_CALLEE: string = "InstanceEncryptionKeyCheckService.checkAtBoot";
const CHECK_CALL: string = `await ${CHECK_CALLEE}();`;
const SERVICE_IMPORT: string =
  'import InstanceEncryptionKeyCheckService from "Common/Server/Services/InstanceEncryptionKeyCheckService";';
const POSTGRES_CONNECT: string = "await PostgresAppInstance.connect();";

// What runs after the check in each process.
const LATER_STEPS: Record<string, Array<string>> = {
  "Index.ts": [
    "await InstanceTokenSigningKeyService.loadTokenSigningKey();",
    "await Redis.connect();",
    "await App.init({",
    "await EnterpriseLoader.load();",
    "await Realtime.init();",
    "await IdentityRoutes.init();",
    "await BaseAPIRoutes.init();",
    "await WorkersRoutes.init();",
    "await TelemetryRoutes.init();",
    "StartupGate.open();",
  ],
  "Migrate.ts": ["await Redis.connect();", "await RunDatabaseMigrations();"],
};

function parse(source: string): ts.SourceFile {
  return ts.createSourceFile(
    "Boot.ts",
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
}

function code(source: string): string {
  return ts.createPrinter({ removeComments: true }).printFile(parse(source));
}

function countOf(haystack: string, needle: string): number {
  return haystack.split(needle).length - 1;
}

function read(file: string): string {
  return code(fs.readFileSync(path.join(APP_ROOT, file), "utf8"));
}

// What is wrong with the order of a boot's code: nothing, when it is right.
function orderProblems(
  source: string,
  laterSteps: Array<string>,
): Array<string> {
  const problems: Array<string> = [];

  if (!source.includes(SERVICE_IMPORT)) {
    problems.push("does not import InstanceEncryptionKeyCheckService");
  }

  if (countOf(source, CHECK_CALL) !== 1) {
    problems.push(`checks the key ${countOf(source, CHECK_CALL)} times`);
    return problems;
  }

  const check: number = source.indexOf(CHECK_CALL);

  if (countOf(source, POSTGRES_CONNECT) !== 1) {
    problems.push("does not connect to Postgres exactly once");
  } else if (source.indexOf(POSTGRES_CONNECT) > check) {
    problems.push("checks the key before Postgres connects");
  }

  for (const laterStep of laterSteps) {
    if (countOf(source, laterStep) < 1) {
      problems.push(`does not run ${laterStep}`);
    } else if (source.indexOf(laterStep) < check) {
      problems.push(`runs ${laterStep} before the key is checked`);
    }
  }

  return problems;
}

interface CheckPlacement {
  ancestors: Array<string>;
  functionName: string | null;
  catchRethrows: boolean;
}

/*
 * The syntax kinds between the check and the function it runs in, innermost
 * first, that function's name, and whether the try it sits in rethrows.
 */
function checkPlacement(source: string): CheckPlacement | null {
  const sourceFile: ts.SourceFile = parse(source);
  let call: ts.CallExpression | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      node.expression.getText(sourceFile) === CHECK_CALLEE
    ) {
      call = node;
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  if (!call) {
    return null;
  }

  const ancestors: Array<ts.Node> = [];
  let node: ts.Node | undefined = (call as ts.CallExpression).parent;

  while (node && !ts.isFunctionLike(node)) {
    ancestors.push(node);
    node = node.parent;
  }

  const declaration: ts.Node | undefined = node?.parent;
  const tryStatement: ts.Node | undefined = ancestors.find(
    (ancestor: ts.Node): boolean => {
      return ts.isTryStatement(ancestor);
    },
  );

  return {
    catchRethrows:
      tryStatement !== undefined &&
      ts.isTryStatement(tryStatement) &&
      (tryStatement.catchClause?.block.getText(sourceFile) || "").includes(
        "throw err;",
      ),
    ancestors: ancestors.map((ancestor: ts.Node): string => {
      return ts.SyntaxKind[ancestor.kind];
    }),
    functionName:
      node &&
      ts.isArrowFunction(node) &&
      declaration &&
      ts.isVariableDeclaration(declaration)
        ? declaration.name.getText(sourceFile)
        : null,
  };
}

const INDEX: string = read("Index.ts");
const MIGRATE: string = read("Migrate.ts");

describe("App/Index.ts checks ENCRYPTION_SECRET", () => {
  test("once, after Postgres connects, before the token signing key, the routes and the workers", () => {
    expect(orderProblems(INDEX, LATER_STEPS["Index.ts"]!)).toEqual([]);
  });

  test("unconditionally, in the boot's try block, whose catch rethrows", () => {
    expect(checkPlacement(INDEX)).toEqual({
      ancestors: [
        "AwaitExpression",
        "ExpressionStatement",
        "Block",
        "TryStatement",
        "Block",
      ],
      functionName: "init",
      catchRethrows: true,
    });
  });
});

describe("App/Migrate.ts checks ENCRYPTION_SECRET", () => {
  test("once, after Postgres connects, before the data migrations", () => {
    expect(orderProblems(MIGRATE, LATER_STEPS["Migrate.ts"]!)).toEqual([]);
  });

  test("unconditionally, in migrate(), whose failure exits 1", () => {
    expect(checkPlacement(MIGRATE)).toEqual({
      ancestors: ["AwaitExpression", "ExpressionStatement", "Block"],
      functionName: "migrate",
      catchRethrows: false,
    });
    expect(MIGRATE).toContain("process.exit(1)");
  });
});

describe("the checks fail on a boot that gets it wrong", () => {
  test("a check moved after the routes", () => {
    const moved: string = code(
      INDEX.replace(CHECK_CALL, "").replace(
        "await WorkersRoutes.init();",
        `await WorkersRoutes.init();\n${CHECK_CALL}`,
      ),
    );

    expect(orderProblems(moved, LATER_STEPS["Index.ts"]!)).toEqual(
      expect.arrayContaining([
        "runs await InstanceTokenSigningKeyService.loadTokenSigningKey(); before the key is checked",
        "runs await App.init({ before the key is checked",
      ]),
    );
  });

  test("a check before Postgres connects", () => {
    const early: string = code(
      INDEX.replace(CHECK_CALL, "").replace(
        POSTGRES_CONNECT,
        `${CHECK_CALL}\n${POSTGRES_CONNECT}`,
      ),
    );

    expect(orderProblems(early, LATER_STEPS["Index.ts"]!)).toContain(
      "checks the key before Postgres connects",
    );
  });

  test("no check at all, or a check behind a condition", () => {
    expect(
      orderProblems(
        code(MIGRATE.replace(CHECK_CALL, "")),
        LATER_STEPS["Migrate.ts"]!,
      ),
    ).toContain("checks the key 0 times");

    const conditional: string = code(
      INDEX.replace(
        CHECK_CALL,
        `if (process.env["CHECK"]) {\n${CHECK_CALL}\n}`,
      ),
    );

    expect(checkPlacement(conditional)?.ancestors).toContain("IfStatement");
  });
});
