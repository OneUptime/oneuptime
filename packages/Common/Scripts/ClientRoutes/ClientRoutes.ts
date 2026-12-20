import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * The routes the clients in this repository call (#14411): the Dashboard,
 * the Admin Dashboard, the Accounts, Status Page and Public Dashboard apps,
 * Common's UI, the mobile app and the CLI.
 *
 * Read from their sources, without running them: every URL a client builds
 * from an API base (APP_API_URL.addRoute(...), IDENTITY_URL, the status
 * page's STATUS_PAGE_API_URL, ...) and every path literal under /api/. A
 * route held in a constant, a lookup table, a helper's parameter or a
 * component's prop is followed to where it is written. A part of a path a
 * client fills at run time with an id is written {}. A URL one of whose
 * parts is neither found nor an id is left out, and listed under
 * `unresolved`, so that nothing here names a route no client calls.
 *
 * npm run generate-client-routes writes what this reads to CLIENT_ROUTES_FILE,
 * which ou-app's client_routes test requests from the composed server, route
 * by route: a route the clients call and the server does not serve fails it
 * (rust/crates/ou-app/tests/app/client_routes.rs). The Common test
 * ClientRoutes.test.ts fails when the file is not what the clients call now.
 */

export type ClientRouteMethod =
  | "GET"
  | "POST"
  | "PUT"
  | "DELETE"
  | "PATCH"
  | "ANY";

export interface ClientRoute {
  /*
   * The method the client sends, or ANY when the sources do not say: the
   * URL is built in one place and sent from another.
   */
  method: ClientRouteMethod;
  // The path as the client sends it, {} for each part filled at run time.
  path: string;
  // The files that call it, from the repository's root.
  callers: Array<string>;
}

export interface ClientRoutes {
  routes: Array<ClientRoute>;
  /*
   * The URLs under an API base whose path could not be read, as
   * "file:line: expression": not checked.
   */
  unresolved: Array<string>;
}

// A part of a path the client fills at run time.
export const PARAM: string = "{}";

// Where the manifest is written, from the repository's root.
export const CLIENT_ROUTES_FILE: string =
  "rust/crates/ou-app/tests/app/client_routes.json";

// The clients' TypeScript sources, from the repository's root.
export const CLIENT_SOURCE_ROOTS: Array<string> = [
  "packages/App/FeatureSet/Accounts/src",
  "packages/App/FeatureSet/AdminDashboard/src",
  "packages/App/FeatureSet/BrowserRecorder/src",
  "packages/App/FeatureSet/Dashboard/src",
  "packages/App/FeatureSet/MobileRecorder/src",
  "packages/App/FeatureSet/PublicDashboard/src",
  "packages/App/FeatureSet/StatusPage/src",
  "packages/Common/UI",
  "packages/MobileApp/src",
];

// The CLI's Rust sources, from the repository's root.
export const CLI_SOURCE_ROOTS: Array<string> = ["rust/crates/ou-cli/src"];

/*
 * The first part of every path a client sends to the server's API, as the
 * browser sends it (packages/Nginx/default.conf.template rewrites the ones
 * that are not /api, /workflow or /runbook). The pages' own paths
 * (/dashboard, /accounts, /status-page, ...) are not the API's.
 */
export const API_PREFIXES: Array<string> = [
  "/api",
  "/identity",
  "/notification",
  "/file",
  "/workflow",
  "/runbook",
  "/status-page-api",
  "/status-page-identity-api",
  "/status-page-sso-api",
  "/status-page-oidc-api",
  "/public-dashboard-api",
];

// The HTTP methods a client call names.
const METHOD_NAMES: Array<string> = ["get", "post", "put", "delete", "patch"];

// A test's, a story's or a declaration's file: no client's code.
const TEST_FILE: RegExp = /\.(test|spec|stories)\.(ts|tsx)$/;

// A Rust unit-test module file (e.g. `tests.rs` or `foo_tests.rs`): no client's code.
const RUST_TEST_FILE: RegExp = /(?:^|\/)(?:tests?|[a-z0-9_]+_tests?)\.rs$/;

/*
 * An inline Rust `#[cfg(test)] mod <name> {` block (distinct from a top-of-file
 * `#[cfg(test)] mod tests;` external module declaration).
 */
const INLINE_RUST_TEST_MOD: RegExp =
  /^#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{/m;

// A TypeScript source.
const TYPESCRIPT_FILE: RegExp = /\.(ts|tsx)$/;

// Where a URL's query or fragment starts.
const QUERY_START: RegExp = /[?#]/;

// The most alternatives one expression is followed to.
const MAX_ALTERNATIVES: number = 64;

// How deep a call or a name is followed.
const MAX_DEPTH: number = 16;

// How many callers up a parameter is followed to the value it is given.
const MAX_CALLER_LEVELS: number = 2;

type Values = Array<string> | null;

/*
 * The values a URL expression has where a function is called from, and the
 * methods that place sends the URL the function returns with: null when the
 * URL is not what the function returns, or the place does not say.
 */
export interface CallSiteReading {
  values: Array<string>;
  methods: Array<ClientRouteMethod> | null;
}

interface ObjectValue {
  // An object literal, or a JSX element's attributes (a component's props).
  node: ts.ObjectLiteralExpression | ts.JsxAttributes;
  scope: Scope;
}

interface Binding {
  values: Values;
  object: ObjectValue | null;
  // What the values were read from: a base, when a longer path is built on it.
  sources: Array<ts.Node>;
}

interface Scope {
  file: SourceFileInfo;
  bindings: Map<string, Binding>;
  depth: number;
  // The parameters met that have no value here: their callers give them.
  missing: Set<ts.ParameterDeclaration>;
}

export interface SourceFileInfo {
  relativePath: string;
  absolutePath: string;
  source: ts.SourceFile;
}

interface Declared {
  node: ts.Node;
  file: SourceFileInfo;
}

interface Held {
  node: ts.Node;
  scope: Scope;
}

interface CallSite {
  call: ts.CallExpression | ts.JsxOpeningLikeElement;
  file: SourceFileInfo;
}

type FunctionNode =
  | ts.FunctionDeclaration
  | ts.ArrowFunction
  | ts.FunctionExpression
  | ts.MethodDeclaration;

const isTestFile: (relativePath: string) => boolean = (
  relativePath: string,
): boolean => {
  return (
    TEST_FILE.test(relativePath) ||
    RUST_TEST_FILE.test(relativePath) ||
    relativePath.endsWith(".d.ts") ||
    relativePath.split("/").some((part: string) => {
      return ["__tests__", "__mocks__", "Tests", "node_modules"].includes(part);
    })
  );
};

const listFiles: (
  root: string,
  directory: string,
  extensions: Array<string>,
) => Array<string> = (
  root: string,
  directory: string,
  extensions: Array<string>,
): Array<string> => {
  const absolute: string = path.join(root, directory);

  if (!fs.existsSync(absolute)) {
    return [];
  }

  const files: Array<string> = [];
  const entries: Array<fs.Dirent> = fs
    .readdirSync(absolute, { withFileTypes: true })
    .sort((a: fs.Dirent, b: fs.Dirent) => {
      return a.name < b.name ? -1 : 1;
    });

  for (const entry of entries) {
    const relative: string = `${directory}/${entry.name}`;

    if (entry.isDirectory()) {
      if (entry.name === "node_modules" || entry.name.startsWith(".")) {
        continue;
      }

      files.push(...listFiles(root, relative, extensions));
    } else if (
      extensions.some((extension: string) => {
        return entry.name.endsWith(extension);
      })
    ) {
      files.push(relative);
    }
  }

  return files;
};

// `base` with `route` added, as Route.addRoute adds it.
export const joinRoute: (base: string, route: string) => string = (
  base: string,
  route: string,
): string => {
  const added: string = route.startsWith("/") ? route : `/${route}`;
  return `${base}${added}`.replace(/\/{2,}/g, "/");
};

// The path of `url`, without a scheme, a host or a query.
export const pathOf: (url: string) => string = (url: string): string => {
  const withoutOrigin: string = url.replace(/^[a-z]+:\/\/[^/]*/i, "");
  const withoutQuery: string = withoutOrigin.split(/[?#]/)[0] || "";
  return withoutQuery.replace(/\/{2,}/g, "/");
};

// Whether `value` is a path a client sends to the server's API.
export const isApiPath: (value: string) => boolean = (
  value: string,
): boolean => {
  return API_PREFIXES.some((prefix: string) => {
    return value.startsWith(`${prefix}/`) && value.length > prefix.length + 1;
  });
};

const nameOf: (node: ts.Node) => string | null = (
  node: ts.Node,
): string | null => {
  if (ts.isIdentifier(node) || ts.isPrivateIdentifier(node)) {
    return node.text;
  }

  if (ts.isPropertyAccessExpression(node)) {
    return node.name.text;
  }

  if (ts.isCallExpression(node)) {
    return nameOf(node.expression);
  }

  if (ts.isElementAccessExpression(node)) {
    const argument: ts.Expression = node.argumentExpression;
    return ts.isStringLiteralLike(argument) ? argument.text : null;
  }

  return null;
};

const ID_LIKE_NAME: RegExp =
  /(^(id|_id|key|token|slug|hash|uuid|fingerprint|code|secret)$)|((Id|ID|Ids|Key|Token|Slug|Hash|Uuid|UUID|Fingerprint|Code|Secret)(String|AsString|Str)?$)/;

const unwrap: (expression: ts.Expression) => ts.Expression = (
  expression: ts.Expression,
): ts.Expression => {
  let node: ts.Expression = expression;

  while (
    ts.isParenthesizedExpression(node) ||
    ts.isNonNullExpression(node) ||
    ts.isAsExpression(node) ||
    ts.isTypeAssertionExpression(node) ||
    ts.isSatisfiesExpression(node)
  ) {
    node = node.expression;
  }

  return node;
};

/*
 * Whether `expression` is a value a client fills a part of a path with at run
 * time, an id: `modelId`, `props.incidentId.toString()`,
 * `encodeURIComponent(noteId)`, `ProjectUtil.getCurrentProjectId()`.
 */
export const isIdLike: (expression: ts.Expression) => boolean = (
  expression: ts.Expression,
): boolean => {
  let node: ts.Expression = unwrap(expression);

  for (;;) {
    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      ["toString", "toLowerCase", "trim"].includes(node.expression.name.text) &&
      node.arguments.length === 0
    ) {
      node = unwrap(node.expression.expression);
      continue;
    }

    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      ["encodeURIComponent", "encodeURI", "String"].includes(
        node.expression.text,
      ) &&
      node.arguments[0]
    ) {
      node = unwrap(node.arguments[0]);
      continue;
    }

    break;
  }

  if (ts.isNewExpression(node) && nameOf(node.expression) === "ObjectID") {
    return true;
  }

  const name: string | null = nameOf(node);
  return name !== null && ID_LIKE_NAME.test(name);
};

const product: (
  left: Values,
  right: Values,
  join: (a: string, b: string) => string,
) => Values = (
  left: Values,
  right: Values,
  join: (a: string, b: string) => string,
): Values => {
  if (!left || !right) {
    return null;
  }

  const values: Array<string> = [];

  for (const a of left) {
    for (const b of right) {
      values.push(join(a, b));
    }
  }

  const unique: Array<string> = Array.from(new Set(values));
  return unique.length > MAX_ALTERNATIVES ? null : unique;
};

const union: (parts: Array<Values>) => Values = (
  parts: Array<Values>,
): Values => {
  const values: Set<string> = new Set();

  for (const part of parts) {
    if (!part) {
      return null;
    }

    part.forEach((value: string) => {
      values.add(value);
    });
  }

  return values.size > 0 && values.size <= MAX_ALTERNATIVES
    ? Array.from(values)
    : null;
};

const concat: (a: string, b: string) => string = (
  a: string,
  b: string,
): string => {
  return a + b;
};

const memberName: (name: ts.Node) => string | null = (
  name: ts.Node,
): string | null => {
  if (
    ts.isIdentifier(name) ||
    ts.isStringLiteral(name) ||
    ts.isNumericLiteral(name)
  ) {
    return name.text;
  }

  return null;
};

const isFunctionNode: (node: ts.Node) => node is FunctionNode = (
  node: ts.Node,
): node is FunctionNode => {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isArrowFunction(node) ||
    ts.isFunctionExpression(node) ||
    ts.isMethodDeclaration(node)
  );
};

// The declaration of `name` that `statement` makes, if it makes one.
const declarationIn: (
  statement: ts.Statement,
  name: string,
) => ts.Node | null = (
  statement: ts.Statement,
  name: string,
): ts.Node | null => {
  if (ts.isVariableStatement(statement)) {
    for (const declaration of statement.declarationList.declarations) {
      if (ts.isIdentifier(declaration.name) && declaration.name.text === name) {
        return declaration;
      }
    }
  }

  if (
    (ts.isFunctionDeclaration(statement) ||
      ts.isClassDeclaration(statement) ||
      ts.isEnumDeclaration(statement) ||
      ts.isTypeAliasDeclaration(statement) ||
      ts.isInterfaceDeclaration(statement)) &&
    statement.name &&
    statement.name.text === name
  ) {
    return statement;
  }

  if (ts.isImportDeclaration(statement) && statement.importClause) {
    const clause: ts.ImportClause = statement.importClause;

    if (clause.name && clause.name.text === name) {
      return clause;
    }

    if (clause.namedBindings && ts.isNamedImports(clause.namedBindings)) {
      for (const element of clause.namedBindings.elements) {
        if (element.name.text === name) {
          return element;
        }
      }
    }
  }

  return null;
};

// Whether `node` is exported from its file.
const isExported: (node: ts.Node) => boolean = (node: ts.Node): boolean => {
  let statement: ts.Node = node;

  while (statement.parent && !ts.isSourceFile(statement.parent)) {
    statement = statement.parent;
  }

  if (!statement.parent || !ts.isSourceFile(statement.parent)) {
    return false;
  }

  const modifiers: ReadonlyArray<ts.ModifierLike> | undefined =
    ts.canHaveModifiers(statement) ? ts.getModifiers(statement) : undefined;

  if (
    modifiers &&
    modifiers.some((modifier: ts.ModifierLike) => {
      return modifier.kind === ts.SyntaxKind.ExportKeyword;
    })
  ) {
    return true;
  }

  // `export default Name;` or `export { Name };` further down.
  return statement.parent.statements.some((other: ts.Statement) => {
    return (
      ts.isExportAssignment(other) ||
      (ts.isExportDeclaration(other) && !other.moduleSpecifier)
    );
  });
};

// The name a function is called by, and what holds it (a class or object).
const calledName: (
  fn: FunctionNode,
) => { name: string; holder: ts.Node | null } | null = (
  fn: FunctionNode,
): { name: string; holder: ts.Node | null } | null => {
  if (ts.isFunctionDeclaration(fn) && fn.name) {
    return { name: fn.name.text, holder: null };
  }

  if (ts.isMethodDeclaration(fn)) {
    const name: string | null = memberName(fn.name);
    return name ? { name, holder: fn.parent } : null;
  }

  const parent: ts.Node = fn.parent;

  if (ts.isVariableDeclaration(parent) && ts.isIdentifier(parent.name)) {
    return { name: parent.name.text, holder: null };
  }

  if (ts.isPropertyAssignment(parent) || ts.isPropertyDeclaration(parent)) {
    const name: string | null = memberName(parent.name);
    return name ? { name, holder: parent.parent } : null;
  }

  return null;
};

/*
 * Reads the paths the clients' sources build. One per repository: it keeps
 * the files it parsed, and what it found out about them.
 */
export class ClientRouteReader {
  private readonly root: string;
  private readonly files: Map<string, SourceFileInfo | null> = new Map();
  private readonly texts: Map<string, string> = new Map();
  // Declarations whose value a longer URL was built on: a base, not a call.
  private readonly extended: Set<ts.Node> = new Set();
  // The model classes' CRUD paths (@CrudApiEndpoint), by class name.
  private crudPaths: Map<string, string> | null = null;
  // The client sources' absolute paths: where callers are looked for.
  private clientFiles: Array<string> = [];
  private readonly callSites: Map<ts.Node, Array<CallSite>> = new Map();
  // Every call and JSX element in the client sources, by the name it calls.
  private callIndex: Map<string, Array<CallSite>> | null = null;
  // The names each computed key of an object literal may be.
  private readonly keys: Map<ts.Node, Array<string>> = new Map();
  // The file each module specifier names, by the folder it is written in.
  private readonly modules: Map<string, SourceFileInfo | null> = new Map();
  // What each import binds.
  private readonly imports: Map<ts.Node, Declared | null> = new Map();

  public constructor(root: string) {
    this.root = root;
  }

  public setClientFiles(absolutePaths: Array<string>): void {
    this.clientFiles = absolutePaths;
  }

  public file(absolutePath: string): SourceFileInfo | null {
    if (this.files.has(absolutePath)) {
      return this.files.get(absolutePath) || null;
    }

    let info: SourceFileInfo | null = null;

    if (fs.existsSync(absolutePath) && fs.statSync(absolutePath).isFile()) {
      info = this.parse(absolutePath, this.text(absolutePath));
    }

    this.files.set(absolutePath, info);
    return info;
  }

  private text(absolutePath: string): string {
    let text: string | undefined = this.texts.get(absolutePath);

    if (text === undefined) {
      text = fs.existsSync(absolutePath)
        ? fs.readFileSync(absolutePath, "utf8")
        : "";
      this.texts.set(absolutePath, text);
    }

    return text;
  }

  public parse(absolutePath: string, text: string): SourceFileInfo {
    this.texts.set(absolutePath, text);
    const info: SourceFileInfo = {
      absolutePath,
      relativePath: path
        .relative(this.root, absolutePath)
        .split(path.sep)
        .join("/"),
      source: ts.createSourceFile(
        absolutePath,
        text,
        ts.ScriptTarget.Latest,
        true,
        absolutePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
      ),
    };
    this.files.set(absolutePath, info);
    return info;
  }

  public scope(file: SourceFileInfo): Scope {
    return { file, bindings: new Map(), depth: 0, missing: new Set() };
  }

  // The file a module specifier names from `from`, or null for a package.
  private resolveModule(
    from: SourceFileInfo,
    specifier: string,
  ): SourceFileInfo | null {
    const key: string = `${path.dirname(from.absolutePath)}|${specifier}`;

    if (!this.modules.has(key)) {
      this.modules.set(key, this.findModule(from, specifier));
    }

    return this.modules.get(key) || null;
  }

  private findModule(
    from: SourceFileInfo,
    specifier: string,
  ): SourceFileInfo | null {
    let base: string | null = null;

    if (specifier.startsWith(".")) {
      base = path.resolve(path.dirname(from.absolutePath), specifier);
    } else if (specifier.startsWith("Common/")) {
      base = path.join(this.root, "packages", specifier);
    }

    if (!base) {
      return null;
    }

    const stripped: string = base.replace(/\.(js|jsx|ts|tsx)$/, "");

    for (const candidate of [
      base,
      `${stripped}.ts`,
      `${stripped}.tsx`,
      path.join(stripped, "index.ts"),
      path.join(stripped, "Index.ts"),
      path.join(stripped, "index.tsx"),
    ]) {
      const info: SourceFileInfo | null = TYPESCRIPT_FILE.test(candidate)
        ? this.file(candidate)
        : null;

      if (info) {
        return info;
      }
    }

    return null;
  }

  // The top-level declaration `name` of `file`, exported or not.
  private topLevel(
    file: SourceFileInfo,
    name: string,
    seen: Set<string>,
  ): Declared | null {
    const key: string = `${file.absolutePath}#${name}`;

    if (seen.has(key)) {
      return null;
    }

    seen.add(key);

    for (const statement of file.source.statements) {
      if (name === "default" && ts.isExportAssignment(statement)) {
        const exported: ts.Expression = unwrap(statement.expression);

        if (ts.isIdentifier(exported)) {
          return this.topLevel(file, exported.text, seen);
        }

        return { node: exported, file };
      }

      if (
        name === "default" &&
        (ts.isFunctionDeclaration(statement) ||
          ts.isClassDeclaration(statement)) &&
        (ts.getModifiers(statement) || []).some((modifier: ts.ModifierLike) => {
          return modifier.kind === ts.SyntaxKind.DefaultKeyword;
        })
      ) {
        return { node: statement, file };
      }

      const found: ts.Node | null = declarationIn(statement, name);

      if (found) {
        if (ts.isImportSpecifier(found) || ts.isImportClause(found)) {
          return this.followImport(file, found, seen);
        }

        return { node: found, file };
      }

      if (
        ts.isExportDeclaration(statement) &&
        statement.moduleSpecifier &&
        ts.isStringLiteral(statement.moduleSpecifier)
      ) {
        const target: SourceFileInfo | null = this.resolveModule(
          file,
          statement.moduleSpecifier.text,
        );

        if (!target) {
          continue;
        }

        if (!statement.exportClause) {
          const viaStar: Declared | null = this.topLevel(target, name, seen);

          if (viaStar) {
            return viaStar;
          }
        } else if (ts.isNamedExports(statement.exportClause)) {
          for (const element of statement.exportClause.elements) {
            if (element.name.text === name) {
              return this.topLevel(
                target,
                (element.propertyName || element.name).text,
                seen,
              );
            }
          }
        }
      }

      if (
        ts.isExportDeclaration(statement) &&
        !statement.moduleSpecifier &&
        statement.exportClause &&
        ts.isNamedExports(statement.exportClause)
      ) {
        for (const element of statement.exportClause.elements) {
          if (element.name.text === name && element.propertyName) {
            return this.topLevel(file, element.propertyName.text, seen);
          }
        }
      }
    }

    return null;
  }

  private followImport(
    file: SourceFileInfo,
    binding: ts.ImportSpecifier | ts.ImportClause,
    seen: Set<string>,
  ): Declared | null {
    if (!this.imports.has(binding)) {
      this.imports.set(binding, this.findImport(file, binding, seen));
    }

    return this.imports.get(binding) || null;
  }

  private findImport(
    file: SourceFileInfo,
    binding: ts.ImportSpecifier | ts.ImportClause,
    seen: Set<string>,
  ): Declared | null {
    let declaration: ts.Node = binding;

    while (!ts.isImportDeclaration(declaration)) {
      declaration = declaration.parent;
    }

    const specifier: ts.Expression = declaration.moduleSpecifier;

    if (!ts.isStringLiteral(specifier)) {
      return null;
    }

    const target: SourceFileInfo | null = this.resolveModule(
      file,
      specifier.text,
    );

    if (!target) {
      return null;
    }

    const importedName: string = ts.isImportClause(binding)
      ? "default"
      : (binding.propertyName || binding.name).text;

    return this.topLevel(target, importedName, seen);
  }

  /*
   * Where `name`, used at `at`, is declared: a variable, a parameter, a
   * function, a class, an enum or a type, in `at`'s scopes or imported.
   */
  public declarationOf(
    name: string,
    at: ts.Node,
    file: SourceFileInfo,
  ): Declared | null {
    let scope: ts.Node | undefined = at.parent;

    while (scope) {
      if (isFunctionNode(scope) || ts.isConstructorDeclaration(scope)) {
        for (const parameter of scope.parameters) {
          if (ts.isIdentifier(parameter.name) && parameter.name.text === name) {
            return { node: parameter, file };
          }

          if (ts.isObjectBindingPattern(parameter.name)) {
            for (const element of parameter.name.elements) {
              if (ts.isIdentifier(element.name) && element.name.text === name) {
                return { node: element, file };
              }
            }
          }
        }
      }

      const statements: ts.NodeArray<ts.Statement> | null =
        ts.isBlock(scope) ||
        ts.isSourceFile(scope) ||
        ts.isModuleBlock(scope) ||
        ts.isCaseClause(scope) ||
        ts.isDefaultClause(scope)
          ? scope.statements
          : null;

      if (statements) {
        for (const statement of statements) {
          const found: ts.Node | null = declarationIn(statement, name);

          if (found) {
            if (ts.isImportSpecifier(found) || ts.isImportClause(found)) {
              return this.followImport(file, found, new Set());
            }

            return { node: found, file };
          }
        }
      }

      scope = scope.parent;
    }

    return null;
  }

  // A scope in `file` for what is declared there, keeping `scope`'s bindings.
  private inner(scope: Scope, file: SourceFileInfo): Scope {
    return {
      file,
      bindings:
        file.absolutePath === scope.file.absolutePath
          ? scope.bindings
          : new Map(),
      depth: scope.depth + 1,
      missing: scope.missing,
    };
  }

  // The values `expression` may have, or null when they cannot be read.
  public evaluate(expression: ts.Expression, scope: Scope): Values {
    if (scope.depth > MAX_DEPTH) {
      return null;
    }

    const node: ts.Expression = unwrap(expression);

    if (ts.isStringLiteralLike(node) || ts.isNumericLiteral(node)) {
      return [node.text];
    }

    if (ts.isTemplateExpression(node)) {
      let values: Values = [node.head.text];
      let inQuery: boolean = QUERY_START.test(node.head.text);
      const inPath: Array<ts.Expression> = [];

      for (const span of node.templateSpans) {
        if (!inQuery) {
          inPath.push(span.expression);
        }

        values = product(
          values,
          inQuery ? [PARAM] : this.part(span.expression, scope),
          concat,
        );
        values = product(values, [span.literal.text], concat);
        inQuery = inQuery || QUERY_START.test(span.literal.text);
      }

      // What the path is built on, before its query, is a base.
      const pathText: string = [
        node.head.text,
        ...node.templateSpans.map((span: ts.TemplateSpan) => {
          return span.literal.text;
        }),
      ]
        .join("")
        .split(/[?#]/)[0] as string;

      if (inPath.length > 1 || (inPath.length === 1 && pathText !== "")) {
        this.markBases(inPath, values, scope);
      }

      return values;
    }

    if (ts.isBinaryExpression(node)) {
      if (node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
        const values: Values = product(
          this.evaluate(node.left, scope),
          this.part(node.right, scope),
          concat,
        );
        this.markBases([node.left], values, scope);
        return values;
      }

      if (
        node.operatorToken.kind === ts.SyntaxKind.BarBarToken ||
        node.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken
      ) {
        return this.evaluate(node.left, scope);
      }

      return null;
    }

    if (ts.isConditionalExpression(node)) {
      const whenTrue: Values = this.evaluate(node.whenTrue, scope);
      const whenFalse: Values = this.evaluate(node.whenFalse, scope);
      const isEmpty: (values: Values) => boolean = (
        values: Values,
      ): boolean => {
        return Boolean(values && values.length === 1 && values[0] === "");
      };

      // Nothing added, the other way: the part that is added is the call.
      if (isEmpty(whenFalse) && whenTrue) {
        return whenTrue;
      }

      if (isEmpty(whenTrue) && whenFalse) {
        return whenFalse;
      }

      return union([whenTrue, whenFalse]);
    }

    if (ts.isIdentifier(node)) {
      return this.identifier(node, scope);
    }

    if (ts.isPropertyAccessExpression(node)) {
      return this.property(node, scope);
    }

    if (ts.isElementAccessExpression(node)) {
      return this.element(node, scope);
    }

    if (ts.isNewExpression(node)) {
      const constructed: string | null = nameOf(node.expression);
      const args: ReadonlyArray<ts.Expression> = node.arguments || [];

      if (constructed === "Route" && args[0]) {
        return this.evaluate(args[0], scope);
      }

      if (constructed === "URL" && args[2]) {
        return this.evaluate(args[2], scope);
      }

      return null;
    }

    if (ts.isCallExpression(node)) {
      return this.call(node, scope);
    }

    return null;
  }

  /*
   * The values of `expression` as a part of a path: its own, or {} when it is
   * an id the client fills at run time.
   */
  private part(expression: ts.Expression, scope: Scope): Values {
    const before: Set<ts.ParameterDeclaration> = new Set(scope.missing);
    const values: Values = this.evaluate(expression, scope);

    if (values) {
      return values;
    }

    if (isIdLike(expression)) {
      // An id's value is never in the sources: its callers are not asked.
      for (const parameter of Array.from(scope.missing)) {
        if (!before.has(parameter)) {
          scope.missing.delete(parameter);
        }
      }

      return [PARAM];
    }

    return null;
  }

  private identifier(node: ts.Identifier, scope: Scope): Values {
    const bound: Binding | undefined = scope.bindings.get(node.text);

    if (bound) {
      return bound.values;
    }

    const declared: Declared | null = this.declarationOf(
      node.text,
      node,
      scope.file,
    );

    if (!declared) {
      return null;
    }

    return this.valueOfDeclaration(declared, scope);
  }

  private valueOfDeclaration(declared: Declared, scope: Scope): Values {
    const declaration: ts.Node = declared.node;
    const inner: Scope = this.inner(scope, declared.file);

    if (ts.isVariableDeclaration(declaration)) {
      if (!declaration.initializer || isReassigned(declaration)) {
        return null;
      }

      return this.evaluate(declaration.initializer, inner);
    }

    if (ts.isParameter(declaration)) {
      const typed: Values = this.literalUnion(declaration.type, inner);

      if (typed) {
        return typed;
      }

      scope.missing.add(declaration);
      return null;
    }

    if (ts.isBindingElement(declaration)) {
      const parameter: ts.Node = declaration.parent.parent;

      if (ts.isParameter(parameter)) {
        const typed: Values = this.propertyType(
          parameter.type,
          memberName(declaration.propertyName || declaration.name),
          inner,
        );

        if (typed) {
          return typed;
        }

        scope.missing.add(parameter);
      }

      return null;
    }

    if (ts.isEnumMember(declaration) || ts.isPropertyDeclaration(declaration)) {
      return declaration.initializer
        ? this.evaluate(declaration.initializer, inner)
        : null;
    }

    if (ts.isPropertyAssignment(declaration)) {
      return this.evaluate(declaration.initializer, inner);
    }

    if (ts.isExpression(declaration)) {
      return this.evaluate(declaration, inner);
    }

    return null;
  }

  // The string literals a type is a union of, or null.
  private literalUnion(type: ts.TypeNode | undefined, scope: Scope): Values {
    if (!type || scope.depth > MAX_DEPTH) {
      return null;
    }

    if (ts.isParenthesizedTypeNode(type)) {
      return this.literalUnion(type.type, scope);
    }

    if (ts.isUnionTypeNode(type)) {
      return union(
        type.types.map((member: ts.TypeNode) => {
          return this.literalUnion(member, scope);
        }),
      );
    }

    if (ts.isLiteralTypeNode(type) && ts.isStringLiteral(type.literal)) {
      return [type.literal.text];
    }

    if (ts.isTypeReferenceNode(type) && ts.isIdentifier(type.typeName)) {
      const declared: Declared | null = this.declarationOf(
        type.typeName.text,
        type,
        scope.file,
      );

      if (declared && ts.isTypeAliasDeclaration(declared.node)) {
        return this.literalUnion(
          declared.node.type,
          this.inner(scope, declared.file),
        );
      }

      if (declared && ts.isEnumDeclaration(declared.node)) {
        const enumScope: Scope = this.inner(scope, declared.file);
        return union(
          declared.node.members.map((member: ts.EnumMember) => {
            return member.initializer
              ? this.evaluate(member.initializer, enumScope)
              : null;
          }),
        );
      }
    }

    return null;
  }

  // The string literals the type of an object parameter's property is.
  private propertyType(
    type: ts.TypeNode | undefined,
    name: string | null,
    scope: Scope,
  ): Values {
    if (!type || !name) {
      return null;
    }

    let literal: ts.TypeNode | undefined = type;
    let typeScope: Scope = scope;

    if (ts.isTypeReferenceNode(type) && ts.isIdentifier(type.typeName)) {
      const declared: Declared | null = this.declarationOf(
        type.typeName.text,
        type,
        scope.file,
      );
      literal =
        declared && ts.isTypeAliasDeclaration(declared.node)
          ? declared.node.type
          : undefined;

      if (declared) {
        typeScope = this.inner(scope, declared.file);
      }

      if (declared && ts.isInterfaceDeclaration(declared.node)) {
        for (const member of declared.node.members) {
          if (
            ts.isPropertySignature(member) &&
            memberName(member.name) === name
          ) {
            return this.literalUnion(member.type, typeScope);
          }
        }
      }
    }

    if (literal && ts.isTypeLiteralNode(literal)) {
      for (const member of literal.members) {
        if (
          ts.isPropertySignature(member) &&
          memberName(member.name) === name
        ) {
          return this.literalUnion(member.type, typeScope);
        }
      }
    }

    return null;
  }

  /*
   * What holds `expression`'s members: an object literal, an enum, a class,
   * or a component's props.
   */
  private holderOf(expression: ts.Expression, scope: Scope): Held | null {
    if (scope.depth > MAX_DEPTH) {
      return null;
    }

    const node: ts.Expression = unwrap(expression);

    if (ts.isObjectLiteralExpression(node)) {
      return { node, scope };
    }

    if (node.kind === ts.SyntaxKind.ThisKeyword) {
      let owner: ts.Node | undefined = node.parent;

      while (owner && !ts.isClassLike(owner)) {
        owner = owner.parent;
      }

      return owner ? { node: owner, scope } : null;
    }

    if (ts.isIdentifier(node)) {
      const bound: Binding | undefined = scope.bindings.get(node.text);

      if (bound) {
        return bound.object
          ? { node: bound.object.node, scope: bound.object.scope }
          : null;
      }

      const declared: Declared | null = this.declarationOf(
        node.text,
        node,
        scope.file,
      );

      if (!declared) {
        return null;
      }

      const inner: Scope = this.inner(scope, declared.file);

      if (ts.isVariableDeclaration(declared.node)) {
        return declared.node.initializer && !isReassigned(declared.node)
          ? this.holderOf(declared.node.initializer, inner)
          : null;
      }

      if (ts.isParameter(declared.node)) {
        scope.missing.add(declared.node);
        return null;
      }

      if (
        ts.isEnumDeclaration(declared.node) ||
        ts.isClassDeclaration(declared.node) ||
        ts.isObjectLiteralExpression(declared.node)
      ) {
        return { node: declared.node, scope: inner };
      }

      return null;
    }

    if (ts.isPropertyAccessExpression(node)) {
      const outer: Held | null = this.holderOf(node.expression, scope);

      if (!outer) {
        return null;
      }

      const member: Held | null = this.member(outer, node.name.text);

      if (!member || !ts.isExpression(member.node)) {
        return null;
      }

      return this.holderOf(member.node, member.scope);
    }

    return null;
  }

  // The names a member's key may be: `name`, or `[Kind.Incident]`.
  private keysOf(name: ts.Node, scope: Scope): Array<string> {
    const plain: string | null = memberName(name);

    if (plain !== null) {
      return [plain];
    }

    if (ts.isComputedPropertyName(name)) {
      let known: Array<string> | undefined = this.keys.get(name);

      if (!known) {
        known =
          this.evaluate(name.expression, {
            file: scope.file,
            bindings: new Map(),
            depth: 0,
            missing: new Set(),
          }) || [];
        this.keys.set(name, known);
      }

      return known;
    }

    return [];
  }

  // The member `name` of `holder`: its initializer, or a method.
  private member(holder: Held, name: string): Held | null {
    const node: ts.Node = holder.node;

    if (ts.isEnumDeclaration(node)) {
      for (const member of node.members) {
        if (memberName(member.name) === name && member.initializer) {
          return { node: member.initializer, scope: holder.scope };
        }
      }
    }

    if (ts.isClassLike(node)) {
      for (const member of node.members) {
        if (!member.name || memberName(member.name) !== name) {
          continue;
        }

        if (ts.isPropertyDeclaration(member) && member.initializer) {
          return { node: member.initializer, scope: holder.scope };
        }

        if (ts.isMethodDeclaration(member)) {
          return { node: member, scope: holder.scope };
        }
      }
    }

    if (ts.isObjectLiteralExpression(node)) {
      for (const property of node.properties) {
        if (
          !property.name ||
          !this.keysOf(property.name, holder.scope).includes(name)
        ) {
          continue;
        }

        if (ts.isPropertyAssignment(property)) {
          return { node: property.initializer, scope: holder.scope };
        }

        if (ts.isShorthandPropertyAssignment(property)) {
          return { node: property.name, scope: holder.scope };
        }

        if (ts.isMethodDeclaration(property)) {
          return { node: property, scope: holder.scope };
        }
      }
    }

    if (ts.isJsxAttributes(node)) {
      for (const attribute of node.properties) {
        if (
          !ts.isJsxAttribute(attribute) ||
          memberName(attribute.name as ts.Node) !== name ||
          !attribute.initializer
        ) {
          continue;
        }

        const initializer: ts.JsxAttributeValue = attribute.initializer;

        if (ts.isStringLiteral(initializer)) {
          return { node: initializer, scope: holder.scope };
        }

        if (ts.isJsxExpression(initializer) && initializer.expression) {
          return { node: initializer.expression, scope: holder.scope };
        }
      }
    }

    return null;
  }

  // `object.name`: an enum's member, a class's static, an object's property.
  private property(node: ts.PropertyAccessExpression, scope: Scope): Values {
    const name: string = node.name.text;

    if (name === "crudApiPath") {
      return this.crudPath(node.expression);
    }

    const holders: Array<Held> = this.holdersOf(node.expression, scope);

    if (holders.length === 0) {
      return this.typedProperty(node, scope);
    }

    const values: Array<Values> = [];

    for (const holder of holders) {
      const member: Held | null = this.member(holder, name);

      if (!member || !ts.isExpression(member.node)) {
        return null;
      }

      values.push(this.evaluate(member.node, member.scope));
    }

    return union(values);
  }

  /*
   * `data.kind` where `data` is a parameter: the string literals its type
   * says `kind` is, when it says.
   */
  private typedProperty(
    node: ts.PropertyAccessExpression,
    scope: Scope,
  ): Values {
    const object: ts.Expression = unwrap(node.expression);

    if (!ts.isIdentifier(object)) {
      return null;
    }

    const declared: Declared | null = this.declarationOf(
      object.text,
      object,
      scope.file,
    );

    if (!declared || !ts.isParameter(declared.node)) {
      return null;
    }

    return this.propertyType(
      declared.node.type,
      node.name.text,
      this.inner(scope, declared.file),
    );
  }

  // `object[key]`: the properties the key may name, or every one.
  private element(node: ts.ElementAccessExpression, scope: Scope): Values {
    const holder: Held | null = this.holderOf(node.expression, scope);

    if (!holder || !ts.isObjectLiteralExpression(holder.node)) {
      return null;
    }

    const keys: Values = this.evaluate(node.argumentExpression, {
      ...scope,
      missing: new Set(),
    });
    const values: Array<Values> = [];

    for (const property of holder.node.properties) {
      const names: Array<string> = property.name
        ? this.keysOf(property.name, holder.scope)
        : [];

      if (
        names.length === 0 ||
        (keys &&
          !names.some((name: string) => {
            return keys.includes(name);
          }))
      ) {
        continue;
      }

      if (!ts.isPropertyAssignment(property)) {
        return null;
      }

      values.push(this.evaluate(property.initializer, holder.scope));
    }

    return values.length > 0 ? union(values) : null;
  }

  private call(node: ts.CallExpression, scope: Scope): Values {
    const callee: ts.Expression = unwrap(node.expression);
    const args: ReadonlyArray<ts.Expression> = node.arguments;

    if (ts.isPropertyAccessExpression(callee)) {
      const method: string = callee.name.text;
      const receiver: ts.Expression = unwrap(callee.expression);
      const receiverName: string | null = nameOf(receiver);

      if (method === "addRoute" && args[0]) {
        this.markBase(receiver, scope);
        return product(
          this.evaluate(receiver, scope),
          this.part(args[0], scope),
          joinRoute,
        );
      }

      if (
        [
          "toString",
          "addQueryParam",
          "addQueryParams",
          "removeQueryString",
          "addRouteParam",
        ].includes(method)
      ) {
        return this.evaluate(receiver, scope);
      }

      if (
        ["replace", "replaceAll"].includes(method) &&
        args[0] &&
        args[1] &&
        ts.isStringLiteralLike(unwrap(args[0]))
      ) {
        const pattern: string = (unwrap(args[0]) as ts.StringLiteralLike).text;
        return product(
          this.evaluate(receiver, scope),
          this.part(args[1], scope),
          (value: string, replacement: string) => {
            return method === "replace"
              ? value.replace(pattern, replacement)
              : value.split(pattern).join(replacement);
          },
        );
      }

      if (["toLowerCase", "trim"].includes(method)) {
        const values: Values = this.evaluate(receiver, scope);
        return values
          ? values.map((value: string) => {
              return method === "trim" ? value.trim() : value.toLowerCase();
            })
          : null;
      }

      if (
        ["fromString", "fromURL", "fromStringLenient"].includes(method) &&
        (receiverName === "URL" || receiverName === "Route") &&
        args[0]
      ) {
        const values: Values = this.evaluate(args[0], scope);
        return values ? values.map(pathOf) : null;
      }

      if (method === "getCrudApiPath") {
        return this.crudPath(receiver);
      }

      const holder: Held | null = this.holderOf(receiver, scope);
      const member: Held | null = holder ? this.member(holder, method) : null;

      if (!member) {
        return null;
      }

      const fn: ts.Node = ts.isExpression(member.node)
        ? unwrap(member.node)
        : member.node;

      return isFunctionNode(fn)
        ? this.invoke(fn, args, scope, member.scope.file)
        : null;
    }

    if (ts.isIdentifier(callee)) {
      if (
        ["encodeURIComponent", "encodeURI", "String"].includes(callee.text) &&
        args[0]
      ) {
        return this.evaluate(args[0], scope);
      }

      if (scope.bindings.has(callee.text)) {
        return null;
      }

      const declared: Declared | null = this.declarationOf(
        callee.text,
        callee,
        scope.file,
      );

      if (!declared) {
        return null;
      }

      let fn: ts.Node = declared.node;

      if (ts.isVariableDeclaration(fn) && fn.initializer) {
        fn = unwrap(fn.initializer);
      }

      return isFunctionNode(fn)
        ? this.invoke(fn, args, scope, declared.file)
        : null;
    }

    return null;
  }

  // What `value`, an argument, binds a parameter to.
  private bindingOf(value: ts.Expression, scope: Scope): Binding {
    const node: ts.Expression = unwrap(value);

    if (ts.isObjectLiteralExpression(node)) {
      return { values: null, object: { node, scope }, sources: [] };
    }

    if (ts.isIdentifier(node)) {
      const bound: Binding | undefined = scope.bindings.get(node.text);

      if (bound && bound.object) {
        return bound;
      }

      const holder: Held | null = this.holderOf(node, {
        ...scope,
        missing: new Set(),
      });

      if (holder && ts.isObjectLiteralExpression(holder.node)) {
        return {
          values: null,
          object: { node: holder.node, scope: holder.scope },
          sources: [],
        };
      }
    }

    return {
      values: this.part(value, scope),
      object: null,
      sources: this.sourcesOf(value, scope, 0),
    };
  }

  // The parameters of `fn` bound to `args`, evaluated in `scope`.
  private bind(
    fn: FunctionNode,
    args: ReadonlyArray<ts.Expression> | ObjectValue,
    scope: Scope,
  ): Map<string, Binding> {
    const bindings: Map<string, Binding> = new Map();

    fn.parameters.forEach(
      (parameter: ts.ParameterDeclaration, index: number) => {
        let binding: Binding | null = null;

        if (Array.isArray(args)) {
          const argument: ts.Expression | undefined = (
            args as ReadonlyArray<ts.Expression>
          )[index];
          binding = argument ? this.bindingOf(argument, scope) : null;
        } else if (index === 0) {
          binding = {
            values: null,
            object: args as ObjectValue,
            sources: [],
          };
        }

        if (ts.isIdentifier(parameter.name)) {
          if (binding) {
            bindings.set(parameter.name.text, binding);
          }

          return;
        }

        if (
          !ts.isObjectBindingPattern(parameter.name) ||
          !binding ||
          !binding.object
        ) {
          return;
        }

        const object: ObjectValue = binding.object;

        for (const element of parameter.name.elements) {
          if (!ts.isIdentifier(element.name)) {
            continue;
          }

          const member: Held | null = this.member(
            { node: object.node, scope: object.scope },
            memberName(element.propertyName || element.name) || "",
          );

          if (member && ts.isExpression(member.node)) {
            bindings.set(
              element.name.text,
              this.bindingOf(member.node, member.scope),
            );
          }
        }
      },
    );

    return bindings;
  }

  // The values `fn` returns when called with `args` from `scope`.
  private invoke(
    fn: FunctionNode,
    args: ReadonlyArray<ts.Expression>,
    scope: Scope,
    file: SourceFileInfo,
  ): Values {
    if (!fn.body || scope.depth > MAX_DEPTH) {
      return null;
    }

    const inner: Scope = {
      file,
      bindings: this.bind(fn, args, scope),
      depth: scope.depth + 1,
      missing: scope.missing,
    };

    if (!ts.isBlock(fn.body)) {
      return this.evaluate(fn.body, inner);
    }

    const returned: Array<Values> = returnsOf(fn.body).map(
      (expression: ts.Expression) => {
        return this.evaluate(expression, inner);
      },
    );

    return returned.length > 0 ? union(returned) : null;
  }

  /*
   * Notes that `bases` were built on, when what was built is a path the
   * server is asked for, or cannot be read.
   */
  private markBases(
    bases: Array<ts.Expression>,
    built: Values,
    scope: Scope,
  ): void {
    const isPath: boolean =
      !built ||
      built.some((value: string) => {
        return isApiPath(pathOf(value)) || value.startsWith("/");
      });

    if (isPath) {
      for (const base of bases) {
        this.markBase(base, scope);
      }
    }
  }

  // Notes that the value `base` names was built on: a base, not a call.
  private markBase(base: ts.Expression, scope: Scope): void {
    for (const source of this.sourcesOf(base, scope, 0)) {
      this.extended.add(source);
    }
  }

  /*
   * The expressions the value of `expression` is read from: the literal,
   * template or call it is, or that the constant, property or parameter it
   * names holds.
   */
  private sourcesOf(
    expression: ts.Expression,
    scope: Scope,
    depth: number,
  ): Array<ts.Node> {
    if (depth > MAX_DEPTH) {
      return [];
    }

    const node: ts.Expression = unwrap(expression);
    const quiet: Scope = { ...scope, missing: new Set() };

    if (ts.isIdentifier(node)) {
      const bound: Binding | undefined = scope.bindings.get(node.text);

      if (bound) {
        return bound.sources;
      }

      const declared: Declared | null = this.declarationOf(
        node.text,
        node,
        scope.file,
      );

      if (
        declared &&
        ts.isVariableDeclaration(declared.node) &&
        declared.node.initializer
      ) {
        return this.sourcesOf(
          declared.node.initializer,
          this.inner(quiet, declared.file),
          depth + 1,
        );
      }

      return [];
    }

    if (
      ts.isPropertyAccessExpression(node) ||
      ts.isElementAccessExpression(node)
    ) {
      const sources: Array<ts.Node> = [];

      for (const holder of this.holdersOf(node.expression, quiet)) {
        const members: Array<Held | null> = ts.isPropertyAccessExpression(node)
          ? [this.member(holder, node.name.text)]
          : this.membersOf(holder);

        for (const member of members) {
          if (member && ts.isExpression(member.node)) {
            sources.push(
              ...this.sourcesOf(member.node, member.scope, depth + 1),
            );
          }
        }
      }

      return sources;
    }

    if (ts.isConditionalExpression(node)) {
      return [
        ...this.sourcesOf(node.whenTrue, scope, depth + 1),
        ...this.sourcesOf(node.whenFalse, scope, depth + 1),
      ];
    }

    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression)
    ) {
      const method: string = node.expression.name.text;

      if (["toString", "addQueryParam", "addQueryParams"].includes(method)) {
        return [
          node,
          ...this.sourcesOf(node.expression.expression, scope, depth + 1),
        ];
      }

      if (["fromString", "fromURL"].includes(method) && node.arguments[0]) {
        return [node, ...this.sourcesOf(node.arguments[0], scope, depth + 1)];
      }
    }

    return [node];
  }

  // The members of an object literal holder: what each property holds.
  private membersOf(holder: Held): Array<Held | null> {
    if (!ts.isObjectLiteralExpression(holder.node)) {
      return [];
    }

    return holder.node.properties.map(
      (property: ts.ObjectLiteralElementLike) => {
        return ts.isPropertyAssignment(property)
          ? { node: property.initializer, scope: holder.scope }
          : null;
      },
    );
  }

  /*
   * What holds `expression`'s members, as holderOf finds it, or, for
   * `TABLE[key]` (directly or through a constant), each entry the key may
   * name.
   */
  private holdersOf(expression: ts.Expression, scope: Scope): Array<Held> {
    const node: ts.Expression = unwrap(expression);

    if (ts.isElementAccessExpression(node)) {
      const keys: Values = this.evaluate(node.argumentExpression, {
        ...scope,
        missing: new Set(),
      });
      const held: Array<Held> = [];

      for (const holder of this.holdersOf(node.expression, scope)) {
        if (!ts.isObjectLiteralExpression(holder.node)) {
          continue;
        }

        for (const property of holder.node.properties) {
          const names: Array<string> = property.name
            ? this.keysOf(property.name, holder.scope)
            : [];
          const named: boolean =
            names.length > 0 &&
            (!keys ||
              names.some((name: string) => {
                return keys.includes(name);
              }));

          if (!named || !ts.isPropertyAssignment(property)) {
            continue;
          }

          const entry: Held | null = this.holderOf(
            property.initializer,
            holder.scope,
          );

          if (entry) {
            held.push(entry);
          }
        }
      }

      return held;
    }

    if (ts.isIdentifier(node) && !scope.bindings.has(node.text)) {
      const declared: Declared | null = this.declarationOf(
        node.text,
        node,
        scope.file,
      );

      if (
        declared &&
        ts.isVariableDeclaration(declared.node) &&
        declared.node.initializer &&
        ts.isElementAccessExpression(unwrap(declared.node.initializer))
      ) {
        return this.holdersOf(
          declared.node.initializer,
          this.inner(scope, declared.file),
        );
      }
    }

    const single: Held | null = this.holderOf(node, scope);
    return single ? [single] : [];
  }

  // The CRUD path of the model `receiver` names: `new Project()` or `Project`.
  private crudPath(receiver: ts.Expression): Values {
    let model: ts.Expression = unwrap(receiver);

    if (ts.isNewExpression(model)) {
      model = model.expression;
    }

    const name: string | null = nameOf(model);
    const crudPath: string | undefined = name
      ? this.modelCrudPaths().get(name)
      : undefined;

    return crudPath ? [crudPath] : null;
  }

  private modelCrudPaths(): Map<string, string> {
    if (this.crudPaths) {
      return this.crudPaths;
    }

    const paths: Map<string, string> = new Map();
    const pattern: RegExp =
      /@CrudApiEndpoint\(\s*new Route\(\s*["'`]([^"'`]+)["'`]\s*\)\s*\)[\s\S]*?\bclass (\w+)/g;

    for (const directory of [
      "packages/Common/Models/DatabaseModels",
      "packages/Common/Models/AnalyticsModels",
    ]) {
      for (const relative of listFiles(this.root, directory, [".ts"])) {
        const text: string = this.text(path.join(this.root, relative));

        for (const match of text.matchAll(pattern)) {
          if (match[1] && match[2]) {
            paths.set(match[2], match[1]);
          }
        }
      }
    }

    this.crudPaths = paths;
    return paths;
  }

  // Whether `node` was found to be the base of a longer URL.
  public isExtended(node: ts.Node): boolean {
    return this.extended.has(node);
  }

  /*
   * The places `fn` is called from, in the client sources: calls of it by
   * name, and, for a component, the JSX elements that render it.
   */
  private callSitesOf(fn: FunctionNode, file: SourceFileInfo): Array<CallSite> {
    const known: Array<CallSite> | undefined = this.callSites.get(fn);

    if (known) {
      return known;
    }

    const sites: Array<CallSite> = [];
    this.callSites.set(fn, sites);
    const called: { name: string; holder: ts.Node | null } | null =
      calledName(fn);

    if (!called) {
      return sites;
    }

    const declaration: ts.Node =
      !ts.isFunctionDeclaration(fn) && ts.isVariableDeclaration(fn.parent)
        ? fn.parent
        : fn;
    const local: boolean = !called.holder && !isExported(declaration);

    for (const site of this.callsNamed(called.name)) {
      if (local && site.file.absolutePath !== file.absolutePath) {
        continue;
      }

      const callee: ts.Expression = ts.isCallExpression(site.call)
        ? site.call.expression
        : (site.call.tagName as ts.Expression);

      if (
        (ts.isCallExpression(site.call) || !called.holder) &&
        this.calls(callee, called, declaration, site.file)
      ) {
        sites.push(site);
      }
    }

    return sites;
  }

  // The calls and JSX elements in the client sources that call `name`.
  private callsNamed(name: string): Array<CallSite> {
    if (!this.callIndex) {
      const index: Map<string, Array<CallSite>> = new Map();
      const add: (key: string | null, site: CallSite) => void = (
        key: string | null,
        site: CallSite,
      ): void => {
        if (!key) {
          return;
        }

        const sites: Array<CallSite> = index.get(key) || [];
        sites.push(site);
        index.set(key, sites);
      };

      for (const absolutePath of this.clientFiles) {
        const info: SourceFileInfo | null = this.file(absolutePath);

        if (!info) {
          continue;
        }

        const visit: (node: ts.Node) => void = (node: ts.Node): void => {
          if (ts.isCallExpression(node)) {
            add(nameOf(unwrap(node.expression)), { call: node, file: info });
          }

          if (
            ts.isJsxOpeningElement(node) ||
            ts.isJsxSelfClosingElement(node)
          ) {
            add(nameOf(node.tagName), { call: node, file: info });
          }

          ts.forEachChild(node, visit);
        };
        visit(info.source);
      }

      this.callIndex = index;
    }

    return this.callIndex.get(name) || [];
  }

  // Whether `callee`, in `file`, is the function `declaration` declares.
  private calls(
    callee: ts.Expression,
    called: { name: string; holder: ts.Node | null },
    declaration: ts.Node,
    file: SourceFileInfo,
  ): boolean {
    const node: ts.Expression = unwrap(callee);

    if (!called.holder) {
      if (!ts.isIdentifier(node) || node.text !== called.name) {
        return false;
      }

      const declared: Declared | null = this.declarationOf(
        node.text,
        node,
        file,
      );
      return Boolean(declared && declared.node === declaration);
    }

    if (
      !ts.isPropertyAccessExpression(node) ||
      node.name.text !== called.name
    ) {
      return false;
    }

    const holder: Held | null = this.holderOf(
      node.expression,
      this.scope(file),
    );
    return Boolean(holder && holder.node === called.holder);
  }

  /*
   * The values `node`, inside `fn`, has when `fn` is called from where the
   * client sources call it, following callers up to `levels` levels.
   */
  public atCallSites(
    node: ts.Expression,
    fn: FunctionNode,
    file: SourceFileInfo,
    levels: number = MAX_CALLER_LEVELS,
  ): Values {
    const values: Set<string> = new Set();

    for (const reading of this.readingsAtCallSites(node, fn, file, levels)) {
      reading.values.forEach((value: string) => {
        values.add(value);
      });
    }

    return values.size > 0 ? Array.from(values) : null;
  }

  /*
   * What `node`, inside `fn`, is at each place the client sources call `fn`
   * from: its values there, and, when `fn` returns the URL `node` builds, the
   * methods that place sends it with.
   */
  public readingsAtCallSites(
    node: ts.Expression,
    fn: FunctionNode,
    file: SourceFileInfo,
    levels: number = MAX_CALLER_LEVELS,
  ): Array<CallSiteReading> {
    const readings: Array<CallSiteReading> = [];
    const returned: boolean = isReturnedBy(node, fn);

    for (const site of this.callSitesOf(fn, file)) {
      const methods: Array<ClientRouteMethod> | null =
        returned && ts.isCallExpression(site.call)
          ? methodsOf(site.call)
          : null;

      for (const bindings of this.bindingsAtCallSite(fn, site, levels)) {
        const found: Values = this.evaluate(node, {
          file,
          bindings,
          depth: 0,
          missing: new Set(),
        });

        if (found) {
          readings.push({
            values: found,
            methods: methods && !methods.includes("ANY") ? methods : null,
          });
        }
      }
    }

    return readings;
  }

  // The bindings of `fn`'s parameters at each place it is called from.
  private bindingsAtCallSites(
    fn: FunctionNode,
    file: SourceFileInfo,
    levels: number,
  ): Array<Map<string, Binding>> {
    return this.callSitesOf(fn, file).flatMap(
      (site: CallSite): Array<Map<string, Binding>> => {
        return this.bindingsAtCallSite(fn, site, levels);
      },
    );
  }

  /*
   * The bindings of `fn`'s parameters where `site` calls it: one, or, when
   * an argument there is a parameter of the caller, one for each place the
   * caller is called from.
   */
  private bindingsAtCallSite(
    fn: FunctionNode,
    site: CallSite,
    levels: number,
  ): Array<Map<string, Binding>> {
    const scope: Scope = this.scope(site.file);
    const bindings: Map<string, Binding> = this.bindAt(fn, site.call, scope);
    const missing: ts.ParameterDeclaration | undefined = Array.from(
      scope.missing,
    )[0];
    const caller: ts.Node | undefined = missing ? missing.parent : undefined;

    if (!(levels > 1 && caller && isFunctionNode(caller))) {
      return [bindings];
    }

    return this.bindingsAtCallSites(caller, site.file, levels - 1).map(
      (outer: Map<string, Binding>): Map<string, Binding> => {
        return this.bindAt(fn, site.call, {
          file: site.file,
          bindings: outer,
          depth: 0,
          missing: new Set(),
        });
      },
    );
  }

  private bindAt(
    fn: FunctionNode,
    call: ts.CallExpression | ts.JsxOpeningLikeElement,
    scope: Scope,
  ): Map<string, Binding> {
    if (ts.isCallExpression(call)) {
      return this.bind(fn, call.arguments, scope);
    }

    return this.bind(fn, { node: call.attributes, scope }, scope);
  }
}

// The expressions a function body returns, outside its nested functions.
const returnsOf: (body: ts.Block) => Array<ts.Expression> = (
  body: ts.Block,
): Array<ts.Expression> => {
  const returned: Array<ts.Expression> = [];
  const visit: (child: ts.Node) => void = (child: ts.Node): void => {
    if (ts.isFunctionLike(child)) {
      return;
    }

    if (ts.isReturnStatement(child) && child.expression) {
      returned.push(child.expression);
    }

    ts.forEachChild(child, visit);
  };
  ts.forEachChild(body, visit);
  return returned;
};

// Whether a `let` or `var` is given another value after its first.
const isReassigned: (declaration: ts.VariableDeclaration) => boolean = (
  declaration: ts.VariableDeclaration,
): boolean => {
  const list: ts.Node = declaration.parent;

  if (
    !ts.isIdentifier(declaration.name) ||
    !ts.isVariableDeclarationList(list) ||
    (list.flags & ts.NodeFlags.Const) !== 0
  ) {
    return false;
  }

  const name: string = declaration.name.text;
  let container: ts.Node = list;

  while (
    container.parent &&
    !ts.isBlock(container) &&
    !ts.isSourceFile(container) &&
    !ts.isFunctionLike(container)
  ) {
    container = container.parent;
  }

  let assigned: boolean = false;
  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind >= ts.SyntaxKind.FirstAssignment &&
      node.operatorToken.kind <= ts.SyntaxKind.LastAssignment &&
      ts.isIdentifier(unwrap(node.left)) &&
      (unwrap(node.left) as ts.Identifier).text === name
    ) {
      assigned = true;
    }

    if (!assigned) {
      ts.forEachChild(node, visit);
    }
  };
  visit(container);
  return assigned;
};

// The object literal `expression` is, or that the constant it names holds.
const objectLiteralOf: (
  expression: ts.Expression | undefined,
) => ts.ObjectLiteralExpression | null = (
  expression: ts.Expression | undefined,
): ts.ObjectLiteralExpression | null => {
  if (!expression) {
    return null;
  }

  const node: ts.Expression = unwrap(expression);

  if (ts.isObjectLiteralExpression(node)) {
    return node;
  }

  if (!ts.isIdentifier(node)) {
    return null;
  }

  let scope: ts.Node | undefined = node.parent;

  while (scope) {
    if (ts.isBlock(scope) || ts.isSourceFile(scope)) {
      for (const statement of scope.statements) {
        const declared: ts.Node | null = declarationIn(statement, node.text);

        if (declared && ts.isVariableDeclaration(declared)) {
          return declared.initializer
            ? objectLiteralOf(declared.initializer)
            : null;
        }
      }
    }

    scope = scope.parent;
  }

  return null;
};

// The method a call of `name` sends.
const methodOfCall: (name: string | null) => ClientRouteMethod | null = (
  name: string | null,
): ClientRouteMethod | null => {
  if (name && METHOD_NAMES.includes(name)) {
    return name.toUpperCase() as ClientRouteMethod;
  }

  return null;
};

// The method an object literal's `method:` property names.
const methodProperty: (
  object: ts.ObjectLiteralExpression,
) => ClientRouteMethod | null = (
  object: ts.ObjectLiteralExpression,
): ClientRouteMethod | null => {
  for (const property of object.properties) {
    if (
      ts.isPropertyAssignment(property) &&
      memberName(property.name) === "method"
    ) {
      const value: ts.Expression = unwrap(property.initializer);
      const name: string | null = ts.isStringLiteralLike(value)
        ? value.text
        : nameOf(value);
      return methodOfCall(name ? name.toLowerCase() : null);
    }
  }

  return null;
};

/*
 * The whole of the URL expression `node` is a part of: through the calls
 * that only add a query or write it out (toString, addQueryParam,
 * URL.fromString), which do not change where it is sent.
 */
const outermostUrl: (node: ts.Expression) => ts.Node = (
  node: ts.Expression,
): ts.Node => {
  let current: ts.Node = node;

  for (;;) {
    const parent: ts.Node = current.parent;

    if (
      ts.isParenthesizedExpression(parent) ||
      ts.isNonNullExpression(parent) ||
      ts.isAsExpression(parent) ||
      ts.isTypeAssertionExpression(parent)
    ) {
      current = parent;
      continue;
    }

    if (
      ts.isPropertyAccessExpression(parent) &&
      ["toString", "addQueryParam", "addQueryParams"].includes(
        parent.name.text,
      ) &&
      ts.isCallExpression(parent.parent)
    ) {
      current = parent.parent;
      continue;
    }

    if (
      ts.isCallExpression(parent) &&
      ["fromString", "fromURL"].includes(nameOf(parent.expression) || "") &&
      parent.arguments[0] === current
    ) {
      current = parent;
      continue;
    }

    return current;
  }
};

// Whether `fn` returns the URL `node` builds.
const isReturnedBy: (node: ts.Expression, fn: FunctionNode) => boolean = (
  node: ts.Expression,
  fn: FunctionNode,
): boolean => {
  const whole: ts.Node = outermostUrl(node);
  const parent: ts.Node = whole.parent;

  if (parent === fn) {
    // An arrow function whose body is the URL.
    return true;
  }

  if (!ts.isReturnStatement(parent)) {
    return false;
  }

  let enclosing: ts.Node = parent.parent;

  while (enclosing && !ts.isFunctionLike(enclosing)) {
    enclosing = enclosing.parent;
  }

  return enclosing === fn;
};

/*
 * The methods the URL `node` builds is sent with: read from the call it is
 * handed to (API.post({ url }), apiClient.get(url)), directly or through the
 * variable it is kept in; ANY when that is not in the sources.
 */
export const methodsOf: (
  node: ts.Expression,
  depth?: number,
) => Array<ClientRouteMethod> = (
  node: ts.Expression,
  depth: number = 0,
): Array<ClientRouteMethod> => {
  const current: ts.Node = outermostUrl(node);
  const parent: ts.Node = current.parent;

  if (ts.isCallExpression(parent) && parent.arguments[0] === current) {
    const called: string | null = nameOf(parent.expression);

    if (called === "fetch") {
      const options: ts.ObjectLiteralExpression | null = objectLiteralOf(
        parent.arguments[1],
      );

      if (parent.arguments[1] && !options) {
        return ["ANY"];
      }

      return [(options ? methodProperty(options) : null) || "GET"];
    }

    const method: ClientRouteMethod | null = methodOfCall(called);

    if (method) {
      return [method];
    }

    if (["navigate", "open", "redirect"].includes(called || "")) {
      return ["GET"];
    }
  }

  if (
    (ts.isPropertyAssignment(parent) ||
      ts.isShorthandPropertyAssignment(parent)) &&
    ["url", "overrideRequestUrl", "requestUrl"].includes(
      memberName(parent.name) || "",
    ) &&
    ts.isObjectLiteralExpression(parent.parent)
  ) {
    const object: ts.ObjectLiteralExpression = parent.parent;
    const named: ClientRouteMethod | null = methodProperty(object);

    if (named) {
      return [named];
    }

    const call: ts.Node = object.parent;

    if (ts.isCallExpression(call) && call.arguments[0] === object) {
      const method: ClientRouteMethod | null = methodOfCall(
        nameOf(call.expression),
      );

      if (method) {
        return [method];
      }
    }
  }

  if (
    ts.isJsxExpression(parent) &&
    ts.isJsxAttribute(parent.parent) &&
    ["href", "src"].includes(memberName(parent.parent.name as ts.Node) || "")
  ) {
    return ["GET"];
  }

  if (
    ts.isBinaryExpression(parent) &&
    parent.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
    parent.right === current &&
    nameOf(parent.left) === "href"
  ) {
    return ["GET"];
  }

  if (
    depth === 0 &&
    ts.isVariableDeclaration(parent) &&
    parent.initializer === current &&
    ts.isIdentifier(parent.name)
  ) {
    const variable: ts.Identifier = parent.name;
    let body: ts.Node = parent;

    while (body.parent && !ts.isFunctionLike(body) && !ts.isSourceFile(body)) {
      body = body.parent;
    }

    const methods: Set<ClientRouteMethod> = new Set();
    const visit: (child: ts.Node) => void = (child: ts.Node): void => {
      const isUse: boolean =
        ts.isIdentifier(child) &&
        child.text === variable.text &&
        child !== variable &&
        !(
          ts.isPropertyAccessExpression(child.parent) &&
          child.parent.name === child
        );

      if (isUse) {
        for (const method of methodsOf(child as ts.Expression, depth + 1)) {
          if (method !== "ANY") {
            methods.add(method);
          }
        }
      }

      ts.forEachChild(child, visit);
    };
    ts.forEachChild(body, visit);

    if (methods.size > 0) {
      return Array.from(methods).sort();
    }
  }

  return ["ANY"];
};

interface Found {
  method: ClientRouteMethod;
  path: string;
  caller: string;
  node: ts.Node | null;
}

/*
 * Whether `node` is a part of a longer URL expression: an argument of
 * addRoute, new Route(...) or new URL(...), a part of a template or a sum,
 * or the receiver of a call that adds to it.
 */
const isPartOfLonger: (node: ts.Node) => boolean = (node: ts.Node): boolean => {
  let current: ts.Node = node;

  while (
    ts.isParenthesizedExpression(current.parent) ||
    ts.isNonNullExpression(current.parent) ||
    ts.isAsExpression(current.parent)
  ) {
    current = current.parent;
  }

  const parent: ts.Node = current.parent;

  if (ts.isTemplateSpan(parent)) {
    return true;
  }

  if (
    ts.isBinaryExpression(parent) &&
    parent.operatorToken.kind === ts.SyntaxKind.PlusToken
  ) {
    return true;
  }

  if (
    ts.isNewExpression(parent) &&
    ["Route", "URL"].includes(nameOf(parent.expression) || "")
  ) {
    return true;
  }

  if (
    ts.isCallExpression(parent) &&
    parent.arguments.includes(current as ts.Expression) &&
    ["addRoute", "fromString", "fromURL"].includes(
      nameOf(parent.expression) || "",
    )
  ) {
    return true;
  }

  return (
    ts.isPropertyAccessExpression(parent) &&
    parent.expression === current &&
    ["addRoute", "toString"].includes(parent.name.text)
  );
};

// Whether `node`, a call of addRoute, is the last addRoute of its chain.
const isLastAddRoute: (node: ts.CallExpression) => boolean = (
  node: ts.CallExpression,
): boolean => {
  let current: ts.Node = node;

  for (;;) {
    const parent: ts.Node = current.parent;

    if (
      ts.isParenthesizedExpression(parent) ||
      ts.isNonNullExpression(parent) ||
      ts.isAsExpression(parent)
    ) {
      current = parent;
      continue;
    }

    if (
      ts.isPropertyAccessExpression(parent) &&
      parent.expression === current &&
      ts.isCallExpression(parent.parent)
    ) {
      if (parent.name.text === "addRoute") {
        return false;
      }

      if (
        [
          "addQueryParam",
          "addQueryParams",
          "removeQueryString",
          "toString",
        ].includes(parent.name.text)
      ) {
        current = parent.parent;
        continue;
      }
    }

    if (
      ts.isCallExpression(parent) &&
      ["fromString", "fromURL"].includes(nameOf(parent.expression) || "") &&
      parent.arguments[0] === current
    ) {
      current = parent;
      continue;
    }

    return true;
  }
};

// Whether the URL `node` builds starts at an API base.
const startsAtApiBase: (
  reader: ClientRouteReader,
  node: ts.CallExpression,
  info: SourceFileInfo,
) => boolean = (
  reader: ClientRouteReader,
  node: ts.CallExpression,
  info: SourceFileInfo,
): boolean => {
  let base: ts.Expression = node;

  while (
    ts.isCallExpression(base) &&
    ts.isPropertyAccessExpression(base.expression) &&
    ["addRoute", "addQueryParam", "addQueryParams"].includes(
      base.expression.name.text,
    )
  ) {
    base = unwrap(base.expression.expression);
  }

  const values: Values = reader.evaluate(base, reader.scope(info));

  return Boolean(
    values &&
      values.some((value: string) => {
        const valuePath: string = pathOf(value);
        return API_PREFIXES.some((prefix: string) => {
          return valuePath === prefix || valuePath.startsWith(`${prefix}/`);
        });
      }),
  );
};

/*
 * The routes one TypeScript source calls, and the URLs under an API base it
 * builds whose path cannot be read.
 */
export const readTypeScriptSource: (
  reader: ClientRouteReader,
  info: SourceFileInfo,
) => { found: Array<Found>; unresolved: Array<string> } = (
  reader: ClientRouteReader,
  info: SourceFileInfo,
): { found: Array<Found>; unresolved: Array<string> } => {
  const found: Array<Found> = [];
  const unresolved: Array<string> = [];

  const where: (node: ts.Node) => string = (node: ts.Node): string => {
    const line: number =
      info.source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
    return `${info.relativePath}:${line}: ${node.getText().replace(/\s+/g, " ")}`;
  };

  const record: (node: ts.Expression, reading: CallSiteReading) => void = (
    node: ts.Expression,
    reading: CallSiteReading,
  ): void => {
    const own: Array<ClientRouteMethod> = methodsOf(node);
    const methods: Array<ClientRouteMethod> =
      own.includes("ANY") && reading.methods ? reading.methods : own;

    for (const value of reading.values) {
      const routePath: string = pathOf(value);

      if (!isApiPath(routePath)) {
        continue;
      }

      for (const method of methods) {
        found.push({
          method,
          path: routePath,
          caller: info.relativePath,
          node,
        });
      }
    }
  };

  /*
   * The values of `node`, following a parameter it needs to its callers:
   * none when they cannot be read.
   */
  const read: (node: ts.Expression) => Array<CallSiteReading> = (
    node: ts.Expression,
  ): Array<CallSiteReading> => {
    const scope: Scope = reader.scope(info);
    const values: Values = reader.evaluate(node, scope);

    if (values) {
      return [{ values, methods: null }];
    }

    const parameter: ts.ParameterDeclaration | undefined = Array.from(
      scope.missing,
    )[0];
    const fn: ts.Node | undefined = parameter ? parameter.parent : undefined;
    return fn && isFunctionNode(fn)
      ? reader.readingsAtCallSites(node, fn, info)
      : [];
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      node.expression.name.text === "addRoute" &&
      isLastAddRoute(node)
    ) {
      const readings: Array<CallSiteReading> = read(node);

      for (const reading of readings) {
        record(node, reading);
      }

      if (readings.length === 0 && startsAtApiBase(reader, node, info)) {
        unresolved.push(where(node));
      }
    } else if (
      (ts.isStringLiteralLike(node) || ts.isTemplateExpression(node)) &&
      !isPartOfLonger(node) &&
      !ts.isImportDeclaration(node.parent) &&
      !ts.isExportDeclaration(node.parent) &&
      !ts.isLiteralTypeNode(node.parent) &&
      !ts.isExternalModuleReference(node.parent)
    ) {
      const head: string = ts.isTemplateExpression(node)
        ? node.head.text
        : node.text;

      if (
        head.startsWith("/") ||
        (ts.isTemplateExpression(node) && head === "")
      ) {
        const readings: Array<CallSiteReading> = read(node);

        for (const reading of readings) {
          record(node, reading);
        }

        if (readings.length === 0 && isApiPath(pathOf(head))) {
          unresolved.push(where(node));
        }
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(info.source);

  return {
    found: found.filter((entry: Found) => {
      return !entry.node || !reader.isExtended(entry.node);
    }),
    unresolved,
  };
};

/*
 * The routes the CLI's Rust sources call: each string under /api/ outside
 * their tests, a format! argument written {}.
 */
export const readRustSource: (
  relativePath: string,
  text: string,
) => Array<Found> = (relativePath: string, text: string): Array<Found> => {
  const testsAt: number = text.search(INLINE_RUST_TEST_MOD);
  const code: string = testsAt >= 0 ? text.slice(0, testsAt) : text;
  const found: Array<Found> = [];
  const literal: RegExp = /"(\/api\/[^"\s]*)"/g;

  for (const match of code.matchAll(literal)) {
    const raw: string = match[1] || "";
    const before: string = code.slice(
      Math.max(0, (match.index || 0) - 120),
      match.index,
    );
    const routePath: string = pathOf(raw.replace(/\{[^}]*\}/g, PARAM));
    const methodMatch: RegExpMatchArray | null = before.match(
      /Method::(GET|POST|PUT|DELETE|PATCH)[^;]*$|\.(get|post|put|delete|patch)_api\([^;]*$/,
    );
    const method: ClientRouteMethod = methodMatch
      ? ((
          methodMatch[1] ||
          methodMatch[2] ||
          "ANY"
        ).toUpperCase() as ClientRouteMethod)
      : "ANY";

    if (isApiPath(routePath)) {
      found.push({ method, path: routePath, caller: relativePath, node: null });
    }
  }

  return found;
};

// One entry per method and path, with every file that calls it.
const collect: (found: Array<Found>) => Array<ClientRoute> = (
  found: Array<Found>,
): Array<ClientRoute> => {
  const byKey: Map<string, ClientRoute> = new Map();

  for (const entry of found) {
    const key: string = `${entry.method} ${entry.path}`;
    const known: ClientRoute | undefined = byKey.get(key);

    if (known) {
      if (!known.callers.includes(entry.caller)) {
        known.callers.push(entry.caller);
      }
    } else {
      byKey.set(key, {
        method: entry.method,
        path: entry.path,
        callers: [entry.caller],
      });
    }
  }

  return Array.from(byKey.values())
    .map((route: ClientRoute) => {
      return { ...route, callers: route.callers.sort() };
    })
    .sort((a: ClientRoute, b: ClientRoute) => {
      if (a.path !== b.path) {
        return a.path < b.path ? -1 : 1;
      }

      return a.method < b.method ? -1 : a.method > b.method ? 1 : 0;
    });
};

// The routes the clients in the repository at `root` call.
export const readClientRoutes: (root: string) => ClientRoutes = (
  root: string,
): ClientRoutes => {
  const reader: ClientRouteReader = new ClientRouteReader(root);
  const found: Array<Found> = [];
  const unresolved: Array<string> = [];
  const sources: Array<string> = [];

  for (const sourceRoot of CLIENT_SOURCE_ROOTS) {
    for (const relative of listFiles(root, sourceRoot, [".ts", ".tsx"])) {
      if (!isTestFile(relative)) {
        sources.push(relative);
      }
    }
  }

  reader.setClientFiles(
    sources.map((relative: string) => {
      return path.join(root, relative);
    }),
  );

  for (const relative of sources) {
    const info: SourceFileInfo | null = reader.file(path.join(root, relative));

    if (!info) {
      continue;
    }

    const read: { found: Array<Found>; unresolved: Array<string> } =
      readTypeScriptSource(reader, info);
    found.push(...read.found);
    unresolved.push(...read.unresolved);
  }

  for (const sourceRoot of CLI_SOURCE_ROOTS) {
    for (const relative of listFiles(root, sourceRoot, [".rs"])) {
      if (isTestFile(relative)) {
        continue;
      }

      found.push(
        ...readRustSource(
          relative,
          fs.readFileSync(path.join(root, relative), "utf8"),
        ),
      );
    }
  }

  // A path found to be the base of a longer one, in any file, is no call.
  const called: Array<Found> = found.filter((entry: Found) => {
    return !entry.node || !reader.isExtended(entry.node);
  });

  return { routes: collect(called), unresolved: unresolved.sort() };
};

// How many URLs whose path cannot be read each file builds: "file (count)".
const unresolvedByFile: (unresolved: Array<string>) => Array<string> = (
  unresolved: Array<string>,
): Array<string> => {
  const counts: Map<string, number> = new Map();

  for (const entry of unresolved) {
    const file: string = entry.split(":")[0] || entry;
    counts.set(file, (counts.get(file) || 0) + 1);
  }

  return Array.from(counts.entries())
    .sort()
    .map(([file, count]: [string, number]) => {
      return `${file} (${count})`;
    });
};

// The manifest's text: what readClientRoutes reads, as CLIENT_ROUTES_FILE holds it.
export const clientRoutesText: (routes: ClientRoutes) => string = (
  routes: ClientRoutes,
): string => {
  return `${JSON.stringify(
    {
      about:
        "The routes the clients in this repository call, read from their sources by packages/Common/Scripts/ClientRoutes/ClientRoutes.ts. Written by npm run generate-client-routes; ou-app's client_routes test requests each from the composed server. Never edited by hand.",
      routes: routes.routes,
      unresolved: unresolvedByFile(routes.unresolved),
    },
    null,
    2,
  )}\n`;
};
