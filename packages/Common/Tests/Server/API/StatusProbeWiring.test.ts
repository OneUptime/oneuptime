import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * Which check each service hands StatusAPI for its probes, pinned from the
 * source: importing App/Index.ts or Nginx/Index.ts would boot the service.
 * Comments are not part of the syntax tree, so a comment can neither satisfy
 * nor break an assertion.
 *
 * The rule is on StatusAPIOptions: liveCheck must not depend on Postgres,
 * Valkey or ClickHouse, and readyCheck checks the ones a service needs to
 * serve its traffic - none for nginx, below. Both services used to
 * pass one datastore check as both, which went unnoticed only because the
 * check could not fail. The negative controls at the bottom feed the
 * checkers that old wiring.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");

const SERVICES: Array<{ name: string; file: string }> = [
  {
    name: "App (the app, worker and telemetry-writer pods)",
    file: "packages/App/Index.ts",
  },
  { name: "Nginx (the ingress)", file: "packages/Nginx/Index.ts" },
];

// Any identifier through which a probe check could reach a datastore.
const DATASTORE_IDENTIFIER: RegExp =
  /InfrastructureStatus|Postgres|Redis|Valkey|Clickhouse/;

type Probe = "liveCheck" | "readyCheck";

const parse: (source: string) => ts.SourceFile = (
  source: string,
): ts.SourceFile => {
  return ts.createSourceFile("Index.ts", source, ts.ScriptTarget.Latest, true);
};

function findAll<T extends ts.Node>(
  root: ts.Node,
  matches: (node: ts.Node) => node is T,
): Array<T> {
  const found: Array<T> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (matches(node)) {
      found.push(node);
    }
    ts.forEachChild(node, visit);
  };

  visit(root);
  return found;
}

/*
 * The function a probe is wired to: the value of liveCheck / readyCheck in
 * the statusOptions object, following an identifier to its declaration.
 */
function probeCheck(file: ts.SourceFile, probe: Probe): ts.Node {
  const statusOptions: ts.PropertyAssignment | undefined = findAll(
    file,
    ts.isPropertyAssignment,
  ).find((property: ts.PropertyAssignment) => {
    return property.name.getText(file) === "statusOptions";
  });

  if (
    !statusOptions ||
    !ts.isObjectLiteralExpression(statusOptions.initializer)
  ) {
    throw new Error("No statusOptions object literal found");
  }

  const property: ts.ObjectLiteralElementLike | undefined =
    statusOptions.initializer.properties.find(
      (element: ts.ObjectLiteralElementLike) => {
        return element.name?.getText(file) === probe;
      },
    );

  if (!property) {
    throw new Error(`statusOptions has no ${probe}`);
  }

  let value: ts.Node = property;

  if (ts.isPropertyAssignment(property)) {
    value = property.initializer;
  } else if (ts.isShorthandPropertyAssignment(property)) {
    value = property.name;
  }

  if (!ts.isIdentifier(value)) {
    return value;
  }

  const name: string = value.text;
  const declaration: ts.VariableDeclaration | undefined = findAll(
    file,
    ts.isVariableDeclaration,
  ).find((candidate: ts.VariableDeclaration) => {
    return candidate.name.getText(file) === name;
  });

  if (!declaration?.initializer) {
    throw new Error(`Cannot find the declaration of ${name}`);
  }

  return declaration.initializer;
}

/*
 * The datastore identifiers a check refers to. An option key such as
 * checkPostgresStatus names a datastore without reaching it.
 */
function datastoresReachedBy(check: ts.Node): Array<string> {
  return findAll(check, ts.isIdentifier)
    .filter((identifier: ts.Identifier) => {
      const parent: ts.Node = identifier.parent;
      return !(ts.isPropertyAssignment(parent) && parent.name === identifier);
    })
    .map((identifier: ts.Identifier) => {
      return identifier.text;
    })
    .filter((name: string) => {
      return DATASTORE_IDENTIFIER.test(name);
    });
}

// The check*Status flags a check sets to true in checkStatusWithRetry calls.
function datastoresCheckedBy(check: ts.Node): Array<string> {
  return findAll(check, ts.isCallExpression)
    .filter((call: ts.CallExpression) => {
      return (
        ts.isPropertyAccessExpression(call.expression) &&
        call.expression.name.text === "checkStatusWithRetry"
      );
    })
    .flatMap((call: ts.CallExpression) => {
      const options: ts.Expression | undefined = call.arguments[0];

      if (!options || !ts.isObjectLiteralExpression(options)) {
        return [];
      }

      return options.properties
        .filter(ts.isPropertyAssignment)
        .filter((flag: ts.PropertyAssignment) => {
          return flag.initializer.kind === ts.SyntaxKind.TrueKeyword;
        })
        .map((flag: ts.PropertyAssignment) => {
          return flag.name.getText();
        });
    });
}

describe.each(SERVICES)("$name", ({ file }: { file: string }) => {
  const source: ts.SourceFile = parse(
    fs.readFileSync(path.join(REPO_ROOT, file), "utf8"),
  );

  test("its liveness check reaches no datastore", () => {
    expect(datastoresReachedBy(probeCheck(source, "liveCheck"))).toEqual([]);
  });
});

/*
 * Which datastores the App's readiness waits for. ClickHouse is read by
 * only some of its routes and shared by every pod: a readiness that waited
 * for it took every app, worker and telemetry-writer pod out of its Service
 * each time ClickHouse restarted, six times in an hour on 2026-11-28, and
 * the whole product with them. Postgres and Valkey stay: almost every
 * request needs them.
 */
describe("App's readiness", () => {
  const source: ts.SourceFile = parse(
    fs.readFileSync(path.join(REPO_ROOT, "packages/App/Index.ts"), "utf8"),
  );

  test("checks Postgres and Valkey, and not ClickHouse", () => {
    expect(
      datastoresCheckedBy(probeCheck(source, "readyCheck")).sort(),
    ).toEqual(["checkPostgresStatus", "checkRedisStatus"]);
  });
});

/*
 * Nginx's readiness must NOT depend on Postgres, Valkey or ClickHouse
 * (issue #12032): the ingress proxies traffic and serves TLS certificates
 * already written to disk while background certificate jobs retry Postgres
 * on their own. Checking Postgres on /status/ready ejected the entire ingress
 * tier from the LoadBalancer on any brief Postgres hiccup, and for good when
 * the database's password was rotated under a running pod.
 *
 * What it does wait for is the certificates' first copy to disk: a new pod
 * starts without them, and fails every custom domain's TLS handshake until
 * the certificate jobs have run once (CertificateSync).
 */
describe("Nginx's readiness", () => {
  const source: ts.SourceFile = parse(
    fs.readFileSync(path.join(REPO_ROOT, "packages/Nginx/Index.ts"), "utf8"),
  );

  test("is decoupled from Postgres, Valkey and ClickHouse", () => {
    expect(datastoresCheckedBy(probeCheck(source, "readyCheck"))).toEqual([]);
    expect(datastoresReachedBy(probeCheck(source, "readyCheck"))).toEqual([]);
  });

  test("waits for the certificates' first copy to disk", () => {
    const calls: Array<string> = findAll(
      probeCheck(source, "readyCheck"),
      ts.isCallExpression,
    ).map((call: ts.CallExpression) => {
      return call.expression.getText(source);
    });

    expect(calls).toContain("CertificateSync.assertFirstCopyDone");
  });
});

describe("the wiring checks themselves", () => {
  const SHARED_CHECK: string = `
    const statusCheck = async () => {
      return await InfrastructureStatus.checkStatusWithRetry({
        checkClickhouseStatus: false,
        checkPostgresStatus: true,
        checkRedisStatus: false,
        retryCount: 3,
      });
    };

    App.init({
      statusOptions: { liveCheck: statusCheck, readyCheck: statusCheck },
    });
  `;

  test("catch a liveness check that reaches a datastore", () => {
    expect(
      datastoresReachedBy(probeCheck(parse(SHARED_CHECK), "liveCheck")),
    ).toEqual(["InfrastructureStatus"]);
  });

  test("read which datastores a readiness check checks", () => {
    expect(
      datastoresCheckedBy(probeCheck(parse(SHARED_CHECK), "readyCheck")),
    ).toEqual(["checkPostgresStatus"]);
  });

  test("catch a readiness check that checks nothing", () => {
    const noChecks: string = `
      App.init({
        statusOptions: { liveCheck: async () => {}, readyCheck: async () => {} },
      });
    `;

    expect(
      datastoresCheckedBy(probeCheck(parse(noChecks), "readyCheck")),
    ).toEqual([]);
  });
});
