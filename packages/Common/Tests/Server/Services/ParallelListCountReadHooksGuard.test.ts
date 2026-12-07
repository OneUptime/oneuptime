import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * A LIST AND ITS COUNT ARE READ AT ONCE WHERE THE TWO ARE NARROWED ALIKE
 * (#12193).
 *
 * BaseAPI.getList reads a page of records and how many there are. It reads
 * the two at the same time where the service says it may
 * (supportsParallelListCount), each with its own copy of the query and of
 * the caller, and one after the other everywhere else. A service that keeps
 * DatabaseService's read hook may. So may one with a read hook of its own
 * (onBeforeFind) that does nothing but rewrite the query, where its countBy
 * rewrites the count's query the same way before it counts: the two reads
 * are then narrowed alike - the privacy filters of a private incident's,
 * alert's or episode's parts, a person's own AI chats - and neither reads
 * anything the other writes.
 *
 * Read from the syntax trees of the services. A read hook only rewrites the
 * query when each of its statements but the last is
 * `findBy.query = <an expression of findBy.query and findBy.props>` and the
 * last returns `{ findBy, carryForward: null }`. countBy rewrites the
 * count's query alike when its statements are the same rewrites of
 * `countBy.query`, from `countBy.query` and `countBy.props`, before it
 * returns `super.countBy(countBy)` - or when it returns
 * `super.countBy({ ...countBy, query: <the same expression> })`. The
 * expressions call functions of the query and the caller that return the
 * query to read and keep no state of their own.
 *
 *   - Such a service reads the two at once: it says so with
 *     `public override supportsParallelListCount: boolean = true`.
 *   - A service with a read hook of its own that says so has hooks that
 *     rewrite alike: a change to one of them that the other does not repeat
 *     fails here, since the count would then say more, or less, than the
 *     list.
 *
 * And a grouped count (#12442): DatabaseService.countByGroup answers for a
 * service with read hooks of its own only where the service narrows the
 * grouped count's query (narrowGroupedCountQuery) - a reader's private
 * incidents they do not own left out of a strip's numbers. That narrowing
 * is the count's own rewrite, of the query and the caller, or a strip
 * would count what the list leaves out.
 */

// packages/Common/Tests/Server/Services -> packages/Common/Server/Services.
const SERVICES_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../Server/Services",
);

interface ServiceClass {
  // The file, under packages/Common/Server/Services.
  file: string;
  hasOwnReadHook: boolean;
  /*
   * The query rewrites of its read hook and of its countBy, each written
   * as `$.query` and `$.props` for the parameter; null for a hook that does
   * more than rewrite the query.
   */
  readRewrites: Array<string> | null;
  countRewrites: Array<string> | null;
  // supportsParallelListCount as the class sets it; null where it does not.
  readsAtOnce: boolean | null;
  /*
   * The rewrite its narrowGroupedCountQuery returns, written as countBy's
   * is: undefined where the class has none, null where it does more than
   * return one.
   */
  groupedCountRewrite?: string | null | undefined;
}

function nameOf(member: ts.ClassElement): string {
  return member.name &&
    (ts.isIdentifier(member.name) || ts.isStringLiteral(member.name))
    ? member.name.text
    : "";
}

function isAccessOf(
  node: ts.Node,
  parameter: string,
  property: string,
): boolean {
  return (
    ts.isPropertyAccessExpression(node) &&
    ts.isIdentifier(node.expression) &&
    node.expression.text === parameter &&
    node.name.text === property
  );
}

const ASSIGNMENT_OPERATORS: ReadonlyArray<ts.SyntaxKind> = [
  ts.SyntaxKind.EqualsToken,
  ts.SyntaxKind.PlusEqualsToken,
  ts.SyntaxKind.MinusEqualsToken,
  ts.SyntaxKind.AsteriskEqualsToken,
  ts.SyntaxKind.SlashEqualsToken,
  ts.SyntaxKind.BarBarEqualsToken,
  ts.SyntaxKind.AmpersandAmpersandEqualsToken,
  ts.SyntaxKind.QuestionQuestionEqualsToken,
];

/*
 * `expression` as text, the parameter written `$`, where it reads the
 * parameter only as `<parameter>.query` and `<parameter>.props` and
 * assigns nothing; null otherwise.
 */
function rewriteOf(
  expression: ts.Expression,
  parameter: string,
  sourceFile: ts.SourceFile,
): string | null {
  const replaced: Array<{ start: number; end: number }> = [];
  let isRewrite: boolean = true;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      (ts.isBinaryExpression(node) &&
        ASSIGNMENT_OPERATORS.includes(node.operatorToken.kind)) ||
      ts.isDeleteExpression(node) ||
      ((ts.isPrefixUnaryExpression(node) ||
        ts.isPostfixUnaryExpression(node)) &&
        (node.operator === ts.SyntaxKind.PlusPlusToken ||
          node.operator === ts.SyntaxKind.MinusMinusToken))
    ) {
      isRewrite = false;
    }

    const parent: ts.Node | undefined = node.parent;

    // A property of that name - `Service.findBy` - is not the parameter.
    const isParameter: boolean =
      ts.isIdentifier(node) &&
      node.text === parameter &&
      !(
        parent &&
        ((ts.isPropertyAccessExpression(parent) && parent.name === node) ||
          (ts.isPropertyAssignment(parent) && parent.name === node))
      );

    if (isParameter) {
      if (
        isAccessOf(parent!, parameter, "query") ||
        isAccessOf(parent!, parameter, "props")
      ) {
        replaced.push({ start: node.getStart(sourceFile), end: node.end });
      } else {
        isRewrite = false;
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(expression);

  if (!isRewrite) {
    return null;
  }

  const start: number = expression.getStart(sourceFile);
  let text: string = sourceFile.text.slice(start, expression.end);

  for (const span of [...replaced].sort(
    (a: { start: number }, b: { start: number }): number => {
      return b.start - a.start;
    },
  )) {
    text =
      text.slice(0, span.start - start) + "$" + text.slice(span.end - start);
  }

  // As written on one line or several: no white space, no trailing comma.
  return text.replace(/\s+/g, "").replace(/,\)/g, ")");
}

function parameterOf(method: ts.MethodDeclaration): string | null {
  const parameter: ts.ParameterDeclaration | undefined = method.parameters[0];

  return method.parameters.length === 1 &&
    parameter &&
    ts.isIdentifier(parameter.name)
    ? parameter.name.text
    : null;
}

// `<parameter>.query = <rewrite>;`: the rewrite, or null.
function queryRewriteOf(
  statement: ts.Statement,
  parameter: string,
  sourceFile: ts.SourceFile,
): string | null {
  if (
    !ts.isExpressionStatement(statement) ||
    !ts.isBinaryExpression(statement.expression) ||
    statement.expression.operatorToken.kind !== ts.SyntaxKind.EqualsToken ||
    !isAccessOf(statement.expression.left, parameter, "query")
  ) {
    return null;
  }

  return rewriteOf(statement.expression.right, parameter, sourceFile);
}

function withoutAwait(expression: ts.Expression): ts.Expression {
  return ts.isAwaitExpression(expression) ? expression.expression : expression;
}

// `super.countBy(<argument>)`: the argument, or null.
function superCountArgumentOf(
  expression: ts.Expression | undefined,
): ts.Expression | null {
  if (!expression) {
    return null;
  }

  const call: ts.Expression = withoutAwait(expression);

  return ts.isCallExpression(call) &&
    ts.isPropertyAccessExpression(call.expression) &&
    call.expression.expression.kind === ts.SyntaxKind.SuperKeyword &&
    call.expression.name.text === "countBy" &&
    call.arguments.length === 1
    ? call.arguments[0]!
    : null;
}

function readRewritesOf(
  method: ts.MethodDeclaration,
  sourceFile: ts.SourceFile,
): Array<string> | null {
  const parameter: string | null = parameterOf(method);
  const statements: Array<ts.Statement> = method.body
    ? Array.from(method.body.statements)
    : [];
  const last: ts.Statement | undefined = statements[statements.length - 1];

  if (!parameter || statements.length < 2 || !last) {
    return null;
  }

  // return { findBy, carryForward: null }
  if (
    !ts.isReturnStatement(last) ||
    !last.expression ||
    !ts.isObjectLiteralExpression(last.expression) ||
    last.expression.properties.length !== 2
  ) {
    return null;
  }

  const returnsHookArgument: boolean = last.expression.properties.every(
    (property: ts.ObjectLiteralElementLike): boolean => {
      if (ts.isShorthandPropertyAssignment(property)) {
        return property.name.text === "findBy" && parameter === "findBy";
      }

      if (!ts.isPropertyAssignment(property) || !property.name) {
        return false;
      }

      const name: string = ts.isIdentifier(property.name)
        ? property.name.text
        : "";

      if (name === "findBy") {
        return (
          ts.isIdentifier(property.initializer) &&
          property.initializer.text === parameter
        );
      }

      return (
        name === "carryForward" &&
        property.initializer.kind === ts.SyntaxKind.NullKeyword
      );
    },
  );

  if (!returnsHookArgument) {
    return null;
  }

  const rewrites: Array<string> = [];

  for (const statement of statements.slice(0, -1)) {
    const rewrite: string | null = queryRewriteOf(
      statement,
      parameter,
      sourceFile,
    );

    if (rewrite === null) {
      return null;
    }

    rewrites.push(rewrite);
  }

  return rewrites;
}

function countRewritesOf(
  method: ts.MethodDeclaration,
  sourceFile: ts.SourceFile,
): Array<string> | null {
  const parameter: string | null = parameterOf(method);
  const statements: Array<ts.Statement> = method.body
    ? Array.from(method.body.statements)
    : [];
  const last: ts.Statement | undefined = statements[statements.length - 1];

  if (!parameter || !last || !ts.isReturnStatement(last)) {
    return null;
  }

  const argument: ts.Expression | null = superCountArgumentOf(last.expression);

  if (!argument) {
    return null;
  }

  // return super.countBy({ ...countBy, query: <rewrite> })
  if (statements.length === 1 && ts.isObjectLiteralExpression(argument)) {
    const [spread, query] = argument.properties;

    if (
      argument.properties.length !== 2 ||
      !spread ||
      !query ||
      !ts.isSpreadAssignment(spread) ||
      !ts.isIdentifier(spread.expression) ||
      spread.expression.text !== parameter ||
      !ts.isPropertyAssignment(query) ||
      !ts.isIdentifier(query.name) ||
      query.name.text !== "query"
    ) {
      return null;
    }

    const rewrite: string | null = rewriteOf(
      query.initializer,
      parameter,
      sourceFile,
    );

    return rewrite === null ? null : [rewrite];
  }

  // countBy.query = <rewrite>; ... return super.countBy(countBy)
  if (!ts.isIdentifier(argument) || argument.text !== parameter) {
    return null;
  }

  const rewrites: Array<string> = [];

  for (const statement of statements.slice(0, -1)) {
    const rewrite: string | null = queryRewriteOf(
      statement,
      parameter,
      sourceFile,
    );

    if (rewrite === null) {
      return null;
    }

    rewrites.push(rewrite);
  }

  return rewrites;
}

/*
 * `narrowGroupedCountQuery(query, props) { return <rewrite>; }`: the
 * rewrite, its two parameters written as countBy's are (`$.query`,
 * `$.props`), where it reads them only as values and assigns nothing; null
 * otherwise.
 */
function groupedCountRewriteOf(
  method: ts.MethodDeclaration,
  sourceFile: ts.SourceFile,
): string | null {
  const [queryParameter, propsParameter] = method.parameters;
  const statements: Array<ts.Statement> = method.body
    ? Array.from(method.body.statements)
    : [];
  const only: ts.Statement | undefined = statements[0];

  if (
    method.parameters.length !== 2 ||
    !queryParameter ||
    !propsParameter ||
    !ts.isIdentifier(queryParameter.name) ||
    !ts.isIdentifier(propsParameter.name) ||
    statements.length !== 1 ||
    !only ||
    !ts.isReturnStatement(only) ||
    !only.expression
  ) {
    return null;
  }

  const written: Map<string, string> = new Map([
    [queryParameter.name.text, "$.query"],
    [propsParameter.name.text, "$.props"],
  ]);
  const replaced: Array<{ start: number; end: number; text: string }> = [];
  let isRewrite: boolean = true;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      (ts.isBinaryExpression(node) &&
        ASSIGNMENT_OPERATORS.includes(node.operatorToken.kind)) ||
      ts.isDeleteExpression(node) ||
      ((ts.isPrefixUnaryExpression(node) ||
        ts.isPostfixUnaryExpression(node)) &&
        (node.operator === ts.SyntaxKind.PlusPlusToken ||
          node.operator === ts.SyntaxKind.MinusMinusToken))
    ) {
      isRewrite = false;
    }

    const parent: ts.Node | undefined = node.parent;

    // A property of that name - `countBy.query` - is not the parameter.
    if (
      ts.isIdentifier(node) &&
      written.has(node.text) &&
      !(
        parent &&
        ((ts.isPropertyAccessExpression(parent) && parent.name === node) ||
          (ts.isPropertyAssignment(parent) && parent.name === node))
      )
    ) {
      replaced.push({
        start: node.getStart(sourceFile),
        end: node.end,
        text: written.get(node.text)!,
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(only.expression);

  if (!isRewrite) {
    return null;
  }

  const start: number = only.expression.getStart(sourceFile);
  let text: string = sourceFile.text.slice(start, only.expression.end);

  for (const span of [...replaced].sort(
    (a: { start: number }, b: { start: number }): number => {
      return b.start - a.start;
    },
  )) {
    text =
      text.slice(0, span.start - start) +
      span.text +
      text.slice(span.end - start);
  }

  return text.replace(/\s+/g, "").replace(/,\)/g, ")");
}

function readsAtOnceOf(member: ts.PropertyDeclaration): boolean | null {
  if (!member.initializer) {
    return null;
  }

  if (member.initializer.kind === ts.SyntaxKind.TrueKeyword) {
    return true;
  }

  return member.initializer.kind === ts.SyntaxKind.FalseKeyword ? false : null;
}

// The class `node` extends, by name: "ProjectReferencesService".
function baseOf(node: ts.ClassDeclaration): string | null {
  for (const clause of node.heritageClauses || []) {
    const type: ts.ExpressionWithTypeArguments | undefined = clause.types[0];

    if (
      clause.token === ts.SyntaxKind.ExtendsKeyword &&
      type &&
      ts.isIdentifier(type.expression)
    ) {
      return type.expression.text;
    }
  }

  return null;
}

interface ReadFile {
  file: string;
  sourceFile: ts.SourceFile;
  classes: Array<ts.ClassDeclaration>;
}

const FILES: Array<ReadFile> = fs
  .readdirSync(SERVICES_DIRECTORY)
  .filter((file: string): boolean => {
    return file.endsWith(".ts");
  })
  .map((file: string): ReadFile => {
    const sourceFile: ts.SourceFile = ts.createSourceFile(
      file,
      fs.readFileSync(path.join(SERVICES_DIRECTORY, file), "utf8"),
      ts.ScriptTarget.Latest,
      true,
    );

    return {
      file,
      sourceFile,
      classes: sourceFile.statements.filter(
        (statement: ts.Statement): statement is ts.ClassDeclaration => {
          return ts.isClassDeclaration(statement);
        },
      ),
    };
  });

/*
 * The base classes of the folder - ProjectReferencesService,
 * LabelAndOwnerRuleBaseService, ... - by name, with the class each
 * extends. The services themselves are mostly named `Service`.
 */
const BASES: Map<string, string> = new Map(
  FILES.flatMap((read: ReadFile): Array<[string, string]> => {
    return read.classes.flatMap(
      (node: ts.ClassDeclaration): Array<[string, string]> => {
        const base: string | null = baseOf(node);

        return node.name && node.name.text !== "Service" && base
          ? [[node.name.text, base]]
          : [];
      },
    );
  }),
);

// Whether the class named `name` is DatabaseService, or extends it.
function isDatabaseService(name: string, depth: number = 0): boolean {
  if (name === "DatabaseService") {
    return true;
  }

  const base: string | undefined = BASES.get(name);

  return base !== undefined && depth < 10 && isDatabaseService(base, depth + 1);
}

function readServices(): Array<ServiceClass> {
  return FILES.flatMap((read: ReadFile): Array<ServiceClass> => {
    const sourceFile: ts.SourceFile = read.sourceFile;
    const file: string = read.file;

    return read.classes
      .filter((node: ts.ClassDeclaration): boolean => {
        const base: string | null = baseOf(node);

        return base !== null && isDatabaseService(base);
      })
      .map((node: ts.ClassDeclaration): ServiceClass => {
        const members: ts.NodeArray<ts.ClassElement> = node.members;
        const methodNamed: (
          name: string,
        ) => ts.MethodDeclaration | undefined = (
          name: string,
        ): ts.MethodDeclaration | undefined => {
          return members.find(
            (member: ts.ClassElement): member is ts.MethodDeclaration => {
              return ts.isMethodDeclaration(member) && nameOf(member) === name;
            },
          );
        };
        const readHook: ts.MethodDeclaration | undefined =
          methodNamed("onBeforeFind");
        const countBy: ts.MethodDeclaration | undefined =
          methodNamed("countBy");
        const groupedCount: ts.MethodDeclaration | undefined = methodNamed(
          "narrowGroupedCountQuery",
        );
        const readsAtOnce: ts.PropertyDeclaration | undefined = members.find(
          (member: ts.ClassElement): member is ts.PropertyDeclaration => {
            return (
              ts.isPropertyDeclaration(member) &&
              nameOf(member) === "supportsParallelListCount"
            );
          },
        );

        return {
          file,
          hasOwnReadHook: Boolean(readHook),
          readRewrites: readHook ? readRewritesOf(readHook, sourceFile) : null,
          countRewrites: countBy ? countRewritesOf(countBy, sourceFile) : null,
          readsAtOnce: readsAtOnce ? readsAtOnceOf(readsAtOnce) : null,
          groupedCountRewrite: groupedCount
            ? groupedCountRewriteOf(groupedCount, sourceFile)
            : undefined,
        };
      });
  });
}

const SERVICES: Array<ServiceClass> = readServices();

// Whether its read hook and its countBy rewrite the query alike.
function rewritesAlike(service: ServiceClass): boolean {
  return (
    service.readRewrites !== null &&
    service.readRewrites.length > 0 &&
    service.countRewrites !== null &&
    JSON.stringify(service.readRewrites) ===
      JSON.stringify(service.countRewrites)
  );
}

describe("a list and its count are read at once where the two are narrowed alike (#12193)", () => {
  test("the services are read, and their read hooks", () => {
    // About 700 services of Postgres tables when this was written.
    expect(SERVICES.length).toBeGreaterThan(650);

    // 71 with a read hook of their own, 64 of them rewriting alike.
    expect(
      SERVICES.filter((service: ServiceClass): boolean => {
        return service.hasOwnReadHook;
      }).length,
    ).toBeGreaterThan(60);

    const alike: Array<string> = SERVICES.filter(rewritesAlike).map(
      (service: ServiceClass): string => {
        return service.file;
      },
    );

    expect(alike.length).toBeGreaterThanOrEqual(64);

    // Each form the hooks take is read.
    for (const file of [
      // A privacy filter of a private incident's parts.
      "IncidentStateTimelineService.ts",
      // Two filters, one in the other: an episode's members.
      "IncidentEpisodeMemberService.ts",
      // The parts named by a log row (PrivateRecordReadFilter.apply).
      "SmsLogService.ts",
      // A person's own chats: a filter with a column name.
      "AIConversationService.ts",
      // A count that spreads its argument.
      "WorkspaceUserAuthTokenService.ts",
      // Awaited rewrites, one inside another.
      "TelemetryExceptionService.ts",
    ]) {
      expect(alike).toContain(file);
    }
  });

  test("a hook that does more than rewrite the query is not read as one", () => {
    const service: (file: string) => ServiceClass = (
      file: string,
    ): ServiceClass => {
      const found: ServiceClass | undefined = SERVICES.find(
        (candidate: ServiceClass): boolean => {
          return candidate.file === file;
        },
      );

      expect(found).toBeDefined();

      return found!;
    };

    // A saved view adds columns to what it selects, and counts row by row.
    expect(service("TableViewService.ts").hasOwnReadHook).toBe(true);
    expect(rewritesAlike(service("TableViewService.ts"))).toBe(false);

    // A read of projects that counts as every service does.
    expect(service("ProjectService.ts").hasOwnReadHook).toBe(true);
    expect(rewritesAlike(service("ProjectService.ts"))).toBe(false);
  });

  test("a service whose read hook and countBy rewrite the query alike reads a list and its count at once", () => {
    const offenders: Array<string> = SERVICES.filter(
      (service: ServiceClass): boolean => {
        return rewritesAlike(service) && service.readsAtOnce !== true;
      },
    ).map((service: ServiceClass): string => {
      return `${service.file}: add \`public override supportsParallelListCount: boolean = true;\``;
    });

    expect(offenders).toEqual([]);
  });

  test("a service with a read hook of its own that reads them at once rewrites the count's query as the list's", () => {
    const offenders: Array<string> = SERVICES.filter(
      (service: ServiceClass): boolean => {
        return (
          service.hasOwnReadHook &&
          service.readsAtOnce === true &&
          !rewritesAlike(service)
        );
      },
    ).map((service: ServiceClass): string => {
      return `${service.file}: onBeforeFind ${JSON.stringify(
        service.readRewrites,
      )}, countBy ${JSON.stringify(service.countRewrites)}`;
    });

    expect(offenders).toEqual([]);
  });
});

describe("a grouped count is narrowed as the count is (#12442)", () => {
  const narrowing: () => Array<ServiceClass> = (): Array<ServiceClass> => {
    return SERVICES.filter((service: ServiceClass): boolean => {
      return service.groupedCountRewrite !== undefined;
    });
  };

  test("the services that narrow one are read: incidents and exception groups", () => {
    expect(
      narrowing()
        .map((service: ServiceClass): string => {
          return service.file;
        })
        .sort(),
    ).toEqual(
      expect.arrayContaining([
        "IncidentService.ts",
        "TelemetryExceptionService.ts",
      ]),
    );

    // A private incident's own filter, and the exception groups' awaited rewrites.
    for (const service of narrowing()) {
      expect([service.file, typeof service.groupedCountRewrite]).toEqual([
        service.file,
        "string",
      ]);
    }
  });

  test("a service that narrows a grouped count narrows it as its countBy narrows a count, and as its read hook narrows a list", () => {
    const offenders: Array<string> = narrowing()
      .filter((service: ServiceClass): boolean => {
        return (
          typeof service.groupedCountRewrite !== "string" ||
          service.countRewrites === null ||
          service.countRewrites.length !== 1 ||
          service.countRewrites[0] !== service.groupedCountRewrite ||
          !rewritesAlike(service)
        );
      })
      .map((service: ServiceClass): string => {
        return `${service.file}: narrowGroupedCountQuery ${JSON.stringify(
          service.groupedCountRewrite,
        )}, countBy ${JSON.stringify(service.countRewrites)}, onBeforeFind ${JSON.stringify(
          service.readRewrites,
        )}`;
      });

    expect(offenders).toEqual([]);
  });

  test("a narrowing that is not the count's is told apart", () => {
    const sourceFile: ts.SourceFile = ts.createSourceFile(
      "Narrowing.ts",
      [
        "class Service extends DatabaseService<Model> {",
        "  protected override async narrowGroupedCountQuery(query: Query<Model>, props: Props): Promise<Query<Model>> {",
        "    return applyIncidentSelfPrivacyFilter(query, props);",
        "  }",
        "  protected override async narrowGroupedCountQuery(query: Query<Model>, props: Props): Promise<Query<Model>> {",
        "    query.isPrivate = false;",
        "    return query;",
        "  }",
        "  protected override async narrowGroupedCountQuery(query: Query<Model>, props: Props): Promise<Query<Model>> {",
        "    return applyIncidentSelfPrivacyFilter((props.isRoot = true) && query, props);",
        "  }",
        "}",
      ].join("\n"),
      ts.ScriptTarget.Latest,
      true,
    );
    const methods: Array<ts.MethodDeclaration> = (
      sourceFile.statements[0] as ts.ClassDeclaration
    ).members.filter(
      (member: ts.ClassElement): member is ts.MethodDeclaration => {
        return ts.isMethodDeclaration(member);
      },
    );

    expect(
      methods.map((method: ts.MethodDeclaration): string | null => {
        return groupedCountRewriteOf(method, sourceFile);
      }),
    ).toEqual(["applyIncidentSelfPrivacyFilter($.query,$.props)", null, null]);
  });
});
