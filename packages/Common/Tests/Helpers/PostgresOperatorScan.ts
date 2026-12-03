import { REPOSITORY_DIRECTORY } from "./TagStripScan";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * POSTGRES'S QUERY OPERATORS HANDED TO A CLICKHOUSE READ (#12542), read
 * from the server code's syntax tree.
 *
 * Postgres's QueryHelper (Server/Types/Database/QueryHelper) and typeorm's
 * In, Raw, Not, ... make TypeORM operators, for the services that read
 * Postgres. A ClickHouse service - one that extends AnalyticsDatabaseService
 * - cannot read one. Its compiler refuses one now
 * (StatementGenerator's isPostgresQueryOperator), but only when the read is
 * made, and a side read that fails is often only logged: a security case's
 * Impact said its changes could not be read, for every case, and a data
 * alert's likely causes left out every deploy. TypeScript cannot tell the
 * two kinds apart: Postgres's QueryHelper types what it returns as any, and
 * both kinds of service share one Query type.
 *
 * findPostgresOperatorsInClickhouseReads names each call of a ClickHouse
 * service's method - the service by its import, or `this` in one - that is
 * handed a Postgres operator as a value: made in its arguments, or held by
 * a variable they name. A value is what an argument holds as written:
 * through object and array literals, spreads, casts, conditionals and
 * property reads, not through another call - a Postgres read's own query,
 * made in an argument, hands the ClickHouse read its rows, not its
 * operators.
 *
 * Not a test file itself (jest only collects *.test.ts).
 */

export interface PostgresOperatorInRead {
  // The repository-relative path.
  file: string;
  // The operator's line.
  line: number;
  // The operator, as made: "QueryHelper.any", or "typeorm.In".
  operator: string;
  // The read handed it: "ChangeEventService.findBy", or "this.findBy".
  read: string;
  // The variable that holds it, when it is not made in the read's arguments.
  heldBy?: string | undefined;
}

// typeorm's functions that make an operator.
const TYPEORM_OPERATOR_FUNCTIONS: ReadonlySet<string> = new Set<string>([
  "And",
  "Any",
  "ArrayContainedBy",
  "ArrayContains",
  "ArrayOverlap",
  "Between",
  "Equal",
  "ILike",
  "In",
  "IsNull",
  "JsonContains",
  "LessThan",
  "LessThanOrEqual",
  "Like",
  "MoreThan",
  "MoreThanOrEqual",
  "Not",
  "Or",
  "Raw",
]);

// typeorm's operator classes, made with `new`.
const TYPEORM_OPERATOR_CLASSES: ReadonlySet<string> = new Set<string>([
  "EqualOperator",
  "FindOperator",
]);

const POSTGRES_QUERY_HELPER: ReadonlyArray<string> = [
  "Server",
  "Types",
  "Database",
  "QueryHelper",
];

const CLICKHOUSE_SERVICE_BASE: string = "AnalyticsDatabaseService";

// What a file that imports Postgres's QueryHelper or typeorm says.
const CAN_MAKE_POSTGRES_OPERATORS: RegExp =
  /Database\/QueryHelper|["']typeorm["']/;

const SERVICES_DIRECTORY: string = "packages/Common/Server/Services";

/*
 * The modules of the ClickHouse services: each file of Server/Services
 * whose class extends AnalyticsDatabaseService, or one that does.
 */
export function listClickhouseServiceModules(): Set<string> {
  const directory: string = path.join(REPOSITORY_DIRECTORY, SERVICES_DIRECTORY);
  const baseOf: Map<string, Set<string>> = new Map();

  for (const name of fs.readdirSync(directory)) {
    if (!name.endsWith(".ts") || name.endsWith(".d.ts")) {
      continue;
    }

    const source: string = fs.readFileSync(path.join(directory, name), "utf8");
    const bases: Set<string> = new Set();

    for (const match of source.matchAll(
      /\bclass\s+[A-Za-z0-9_]+(?:<[^{]*?>)?\s+extends\s+([A-Za-z0-9_]+)/g,
    )) {
      bases.add(match[1]!);
    }

    baseOf.set(name.replace(/\.ts$/, ""), bases);
  }

  const modules: Set<string> = new Set();
  const classes: Set<string> = new Set([CLICKHOUSE_SERVICE_BASE]);
  let grew: boolean = true;

  while (grew) {
    grew = false;

    for (const [module, bases] of baseOf) {
      if (
        !modules.has(module) &&
        Array.from(bases).some((base: string): boolean => {
          return classes.has(base);
        })
      ) {
        modules.add(module);
        // A module's class is named as its file is.
        classes.add(module);
        grew = true;
      }
    }
  }

  return modules;
}

// An import's path, as segments of the repository, or of a package's name.
function segmentsOf(file: string, specifier: string): Array<string> {
  const joined: string = specifier.startsWith(".")
    ? path.posix.join(path.posix.dirname(file), specifier)
    : specifier;

  return joined.replace(/\.(ts|tsx|js)$/, "").split("/");
}

function endsWith(
  segments: ReadonlyArray<string>,
  tail: ReadonlyArray<string>,
): boolean {
  return (
    segments.length >= tail.length &&
    tail.every((segment: string, index: number): boolean => {
      return segments[segments.length - tail.length + index] === segment;
    })
  );
}

function isFunctionLike(node: ts.Node): boolean {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isFunctionExpression(node) ||
    ts.isArrowFunction(node) ||
    ts.isMethodDeclaration(node) ||
    ts.isConstructorDeclaration(node) ||
    ts.isGetAccessorDeclaration(node) ||
    ts.isSetAccessorDeclaration(node)
  );
}

/*
 * Where a variable can be read from: a const or let, its block; a
 * variable given an operator, its whole function, as it may be declared
 * outside the block that gives it one.
 */
function scopeOf(node: ts.Node, kind: "declared" | "given"): ts.Node {
  let current: ts.Node | undefined = node.parent;

  while (
    current &&
    !isFunctionLike(current) &&
    !ts.isSourceFile(current) &&
    !(
      kind === "declared" &&
      (ts.isBlock(current) ||
        ts.isCaseBlock(current) ||
        ts.isForStatement(current) ||
        ts.isForOfStatement(current) ||
        ts.isForInStatement(current))
    )
  ) {
    current = current.parent;
  }

  return current || node.getSourceFile();
}

function contains(outer: ts.Node, inner: ts.Node): boolean {
  return inner.pos >= outer.pos && inner.end <= outer.end;
}

/*
 * Whether a node's value is carried, as written, to its parent: the
 * parent holds it, rather than calling something with it.
 */
function carriesValue(node: ts.Node): boolean {
  const parent: ts.Node = node.parent;

  if (
    ts.isObjectLiteralExpression(parent) ||
    ts.isArrayLiteralExpression(parent) ||
    ts.isSpreadElement(parent) ||
    ts.isSpreadAssignment(parent) ||
    ts.isParenthesizedExpression(parent) ||
    ts.isAsExpression(parent) ||
    ts.isTypeAssertionExpression(parent) ||
    ts.isNonNullExpression(parent) ||
    ts.isSatisfiesExpression(parent) ||
    ts.isShorthandPropertyAssignment(parent)
  ) {
    return true;
  }

  if (ts.isPropertyAssignment(parent)) {
    return parent.initializer === node;
  }

  if (ts.isConditionalExpression(parent)) {
    return parent.whenTrue === node || parent.whenFalse === node;
  }

  if (ts.isBinaryExpression(parent)) {
    return [
      ts.SyntaxKind.BarBarToken,
      ts.SyntaxKind.QuestionQuestionToken,
      ts.SyntaxKind.AmpersandAmpersandToken,
    ].includes(parent.operatorToken.kind);
  }

  // A value read from what holds the operator: `data.query`, `queries[0]`.
  if (
    ts.isPropertyAccessExpression(parent) ||
    ts.isElementAccessExpression(parent)
  ) {
    return parent.expression === node;
  }

  return false;
}

/*
 * The node a value is carried up to, as written: where it stops being held
 * and starts being used.
 */
function carriedTo(node: ts.Node): ts.Node {
  let current: ts.Node = node;

  while (current.parent && carriesValue(current)) {
    current = current.parent;
  }

  return current;
}

interface Operator {
  node: ts.Node;
  name: string;
}

interface Read {
  call: ts.CallExpression;
  name: string;
}

interface HeldOperator {
  scope: ts.Node;
  variable: string;
  operator: Operator;
}

export function findPostgresOperatorsInClickhouseReads(
  file: string,
  source: string,
  clickhouseServiceModules: ReadonlySet<string>,
): Array<PostgresOperatorInRead> {
  // Only a file that can make a Postgres operator can hand one over.
  if (!CAN_MAKE_POSTGRES_OPERATORS.test(source)) {
    return [];
  }

  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const helpers: Set<string> = new Set();
  // The local name of each typeorm operator, to its own.
  const typeormOperators: Map<string, string> = new Map();
  const services: Set<string> = new Set();

  for (const statement of sourceFile.statements) {
    if (
      !ts.isImportDeclaration(statement) ||
      !statement.importClause ||
      !ts.isStringLiteral(statement.moduleSpecifier)
    ) {
      continue;
    }

    const specifier: string = statement.moduleSpecifier.text;
    const clause: ts.ImportClause = statement.importClause;
    const segments: Array<string> = segmentsOf(file, specifier);

    if (endsWith(segments, POSTGRES_QUERY_HELPER) && clause.name) {
      helpers.add(clause.name.text);
    }

    if (
      endsWith(segments.slice(0, -1), ["Server", "Services"]) &&
      clickhouseServiceModules.has(segments[segments.length - 1]!) &&
      clause.name
    ) {
      services.add(clause.name.text);
    }

    if (
      specifier === "typeorm" &&
      clause.namedBindings &&
      ts.isNamedImports(clause.namedBindings)
    ) {
      for (const element of clause.namedBindings.elements) {
        const imported: string = (element.propertyName || element.name).text;

        if (
          TYPEORM_OPERATOR_FUNCTIONS.has(imported) ||
          TYPEORM_OPERATOR_CLASSES.has(imported)
        ) {
          typeormOperators.set(element.name.text, imported);
        }
      }
    }
  }

  const operators: Array<Operator> = [];
  const reads: Array<Read> = [];

  const isInClickhouseService: (node: ts.Node) => boolean = (
    node: ts.Node,
  ): boolean => {
    let current: ts.Node | undefined = node.parent;

    while (current) {
      if (ts.isClassDeclaration(current) || ts.isClassExpression(current)) {
        return (current.heritageClauses || []).some(
          (clause: ts.HeritageClause): boolean => {
            return clause.types.some(
              (type: ts.ExpressionWithTypeArguments): boolean => {
                return (
                  ts.isIdentifier(type.expression) &&
                  type.expression.text === CLICKHOUSE_SERVICE_BASE
                );
              },
            );
          },
        );
      }

      current = current.parent;
    }

    return false;
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isCallExpression(node)) {
      const callee: ts.Expression = node.expression;

      if (
        ts.isPropertyAccessExpression(callee) &&
        ts.isIdentifier(callee.expression) &&
        helpers.has(callee.expression.text)
      ) {
        operators.push({
          node,
          name: `${callee.expression.text}.${callee.name.text}`,
        });
      }

      if (
        ts.isIdentifier(callee) &&
        TYPEORM_OPERATOR_FUNCTIONS.has(typeormOperators.get(callee.text) || "")
      ) {
        operators.push({
          node,
          name: `typeorm.${typeormOperators.get(callee.text)}`,
        });
      }

      if (ts.isPropertyAccessExpression(callee)) {
        const target: ts.Expression = callee.expression;

        if (ts.isIdentifier(target) && services.has(target.text)) {
          reads.push({
            call: node,
            name: `${target.text}.${callee.name.text}`,
          });
        } else if (
          (target.kind === ts.SyntaxKind.ThisKeyword ||
            target.kind === ts.SyntaxKind.SuperKeyword) &&
          isInClickhouseService(node)
        ) {
          reads.push({
            call: node,
            name: `${target.getText(sourceFile)}.${callee.name.text}`,
          });
        }
      }
    }

    if (
      ts.isNewExpression(node) &&
      ts.isIdentifier(node.expression) &&
      TYPEORM_OPERATOR_CLASSES.has(
        typeormOperators.get(node.expression.text) || "",
      )
    ) {
      operators.push({
        node,
        name: `typeorm.${typeormOperators.get(node.expression.text)}`,
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  if (operators.length === 0 || reads.length === 0) {
    return [];
  }

  // The variables an operator is held by: declared with it, or given it.
  const held: Array<HeldOperator> = [];

  for (const operator of operators) {
    const top: ts.Node = carriedTo(operator.node);
    const parent: ts.Node | undefined = top.parent;

    if (
      parent &&
      ts.isVariableDeclaration(parent) &&
      parent.initializer === top &&
      ts.isIdentifier(parent.name)
    ) {
      held.push({
        scope: scopeOf(parent, "declared"),
        variable: parent.name.text,
        operator,
      });
    }

    if (
      parent &&
      ts.isBinaryExpression(parent) &&
      parent.right === top &&
      parent.operatorToken.kind === ts.SyntaxKind.EqualsToken
    ) {
      // `query = {...}`, `query.time = ...` or `query["time"] = ...`: the query holds it.
      let target: ts.Expression = parent.left;

      while (
        ts.isPropertyAccessExpression(target) ||
        ts.isElementAccessExpression(target)
      ) {
        target = target.expression;
      }

      if (ts.isIdentifier(target)) {
        held.push({
          scope: scopeOf(parent, "given"),
          variable: target.text,
          operator,
        });
      }
    }
  }

  const found: Array<PostgresOperatorInRead> = [];
  const lineOf: (node: ts.Node) => number = (node: ts.Node): number => {
    return (
      sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line +
      1
    );
  };
  const isArgumentOf: (read: Read, node: ts.Node) => boolean = (
    read: Read,
    node: ts.Node,
  ): boolean => {
    return read.call.arguments.some((argument: ts.Expression): boolean => {
      return argument === node;
    });
  };

  for (const read of reads) {
    // Made in the read's arguments, as a value of one.
    for (const operator of operators) {
      if (
        contains(read.call, operator.node) &&
        isArgumentOf(read, carriedTo(operator.node))
      ) {
        found.push({
          file,
          line: lineOf(operator.node),
          operator: operator.name,
          read: read.name,
        });
      }
    }

    // Held by a variable the arguments name, as a value of one: `{ query }` names query.
    const named: Set<string> = new Set();
    const collect: (node: ts.Node) => void = (node: ts.Node): void => {
      if (ts.isIdentifier(node) && isArgumentOf(read, carriedTo(node))) {
        named.add(node.text);
      }

      ts.forEachChild(node, collect);
    };

    read.call.arguments.forEach(collect);

    for (const holding of held) {
      if (named.has(holding.variable) && contains(holding.scope, read.call)) {
        found.push({
          file,
          line: lineOf(holding.operator.node),
          operator: holding.operator.name,
          read: read.name,
          heldBy: holding.variable,
        });
      }
    }
  }

  return found;
}
