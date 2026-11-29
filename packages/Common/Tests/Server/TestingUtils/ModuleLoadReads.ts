import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * READS, AS A MODULE LOADS, OF A MODULE OF ITS OWN IMPORT CYCLE (#11566).
 *
 * The servers run each module transpiled on its own to CommonJS
 * (Server/Utils/TsNode/Transpiler.js): an import is a require() where the
 * import statement is, and a read of what it imports is a read of the
 * exporting module's exports object when the code runs. Modules that
 * import each other, directly or through others, form a cycle, and Node
 * hands a module that requires one still loading its exports object as far
 * as it got: a class, a const or an enum it has not reached yet is
 * undefined. So code that runs as a module loads - its top level, a static
 * member, a decorator, the constructor of a class it makes then, a function
 * it calls then - and reads an import from its own cycle reads undefined
 * whenever that module happens to be loading first: in a test that imports
 * it first, in another entry point, or after any new import changes the
 * order. Kept in a table, the undefined stays for the life of the process
 * (RuleRunRegistry's 26 empty rule types, cbf7606f45f); dereferenced, it
 * throws, and the module does not load ("X_1.default is not a constructor").
 *
 * This reads the modules as the servers compile them, with the TypeScript
 * compiler's parser, and finds each such read:
 *
 *   - the import graph, of the requires the CommonJS keeps: an import used
 *     only as a type is left out, as the compiler leaves it out, unless a
 *     decorated member's type names it (decorator metadata);
 *   - its cycles (the strongly connected parts of the graph);
 *   - in each module of a cycle, the code that runs as it loads, followed
 *     into the local functions it calls, the callbacks it hands map,
 *     forEach and the like, the classes it makes, and - across modules of
 *     the same cycle - the functions, static methods and constructors of
 *     other modules it calls;
 *   - each read in that code of an import from the same cycle, but for one
 *     the importing module has by then: a function declaration's export
 *     (the CommonJS assigns those first), or a re-export of a module outside
 *     the cycle that its module makes before its first require of the
 *     cycle (the getter is defined there).
 *
 * A read inside a function, a method, a getter or an arrow function that
 * nothing calls as the module loads is not one: it runs when called, by
 * when every module has loaded.
 */

export type LoadTimeReadKind =
  // Kept: in a table, a constant, an argument - undefined for good.
  | "captured"
  // `X.y`, `X()`, `new X()`, `extends X`, `[...X]`: the load throws.
  | "member"
  | "call"
  | "new"
  | "extends"
  | "spread";

export interface LoadTimeRead {
  // The module that reads, from the scanned root: "Server/Services/X.ts".
  file: string;
  line: number;
  // The name it reads by.
  name: string;
  // The export that name is of its module: "default", or the export's name.
  exportName: string;
  // That module.
  from: string;
  kind: LoadTimeReadKind;
  // How the read runs as a module loads: "load of A.ts > build() > ...".
  via: string;
}

// The modules scanned, by path from a root, with "/" between folders.
export interface ModuleFiles {
  list: () => Array<string>;
  read: (file: string) => string;
}

export interface LoadTimeReadsScan {
  reads: Array<LoadTimeRead>;
  // The modules of a module's cycle, itself among them; just itself if none.
  getCycle: (file: string) => ReadonlyArray<string>;
}

type ImportKind = "default" | "named" | "namespace";

interface ImportBinding {
  target: string | null;
  exportName: string;
  kind: ImportKind;
}

// A require() the module's CommonJS makes, in the order it makes them.
interface EmittedRequire {
  target: string;
  kind: "import" | "side-effect" | "re-export";
  // The local names an import binds; the names a re-export exports.
  names: Array<string>;
}

interface ExportEntry {
  // What it is: a declaration of the module, by node or by local name.
  node?: ts.Node | undefined;
  local?: string | undefined;
  // Or another module's export it stands for.
  reExport?: { target: string | null; exportName: string } | undefined;
  // The import a local re-export (`export { X }`) is of.
  viaImport?: string | undefined;
}

interface ParsedModule {
  file: string;
  sourceFile: ts.SourceFile;
  imports: Map<string, ImportBinding>;
  requires: Array<EmittedRequire>;
  exports: Map<string, ExportEntry>;
  declarations: Map<string, ts.Node>;
}

interface Entry {
  kind: "top" | "function" | "new";
  node: ts.Node;
  via: string;
  // The module whose load runs it.
  root: string;
  classNode?: ts.ClassLikeDeclaration | undefined;
  isStatic?: boolean | undefined;
}

const SOURCE_EXTENSIONS: ReadonlyArray<string> = [".ts", ".tsx"];

// `map`, `forEach` and the rest call their callback before they return.
const CALLING_METHODS: ReadonlySet<string> = new Set([
  "map",
  "forEach",
  "filter",
  "reduce",
  "reduceRight",
  "flatMap",
  "some",
  "every",
  "find",
  "findIndex",
  "findLast",
  "findLastIndex",
  "sort",
  "toSorted",
]);

// Folders that hold no module a server loads.
const SKIPPED_FOLDERS: ReadonlySet<string> = new Set([
  "node_modules",
  "build",
  "dist",
  "Tests",
]);

export const COMMON_ROOT: string = path.resolve(__dirname, "..", "..", "..");

// What a server loads of Common.
export const COMMON_SERVER_FOLDERS: ReadonlyArray<string> = [
  "Server",
  "Models",
  "Types",
  "Utils",
];

// Common's modules on disk, as the servers load them.
export function commonModuleFiles(
  folders: ReadonlyArray<string> = COMMON_SERVER_FOLDERS,
): ModuleFiles {
  const files: Array<string> = [];

  const walk: (relativeDirectory: string) => void = (
    relativeDirectory: string,
  ): void => {
    const absolute: string = path.join(COMMON_ROOT, relativeDirectory);

    for (const entry of fs.readdirSync(absolute, { withFileTypes: true })) {
      if (SKIPPED_FOLDERS.has(entry.name)) {
        continue;
      }

      const relative: string = `${relativeDirectory}/${entry.name}`;

      if (entry.isDirectory()) {
        walk(relative);
      } else if (isSourceFile(entry.name)) {
        files.push(relative);
      }
    }
  };

  for (const folder of folders) {
    walk(folder);
  }

  return {
    list: (): Array<string> => {
      return files;
    },
    read: (file: string): string => {
      return fs.readFileSync(path.join(COMMON_ROOT, file), "utf8");
    },
  };
}

// A test's own modules, by path and source.
export function moduleFilesOf(sources: Record<string, string>): ModuleFiles {
  return {
    list: (): Array<string> => {
      return Object.keys(sources);
    },
    read: (file: string): string => {
      const source: string | undefined = sources[file];

      if (source === undefined) {
        throw new Error(`No module ${file}`);
      }

      return source;
    },
  };
}

function isSourceFile(name: string): boolean {
  return (
    !name.endsWith(".d.ts") &&
    SOURCE_EXTENSIONS.some((extension: string): boolean => {
      return name.endsWith(extension);
    })
  );
}

function hasModifier(node: ts.Node, kind: ts.SyntaxKind): boolean {
  return Boolean(
    ts.canHaveModifiers(node) &&
      (ts.getModifiers(node) || []).some((modifier: ts.Modifier): boolean => {
        return modifier.kind === kind;
      }),
  );
}

function isStaticMember(node: ts.Node): boolean {
  return hasModifier(node, ts.SyntaxKind.StaticKeyword);
}

function isFunctionLike(node: ts.Node): boolean {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isArrowFunction(node) ||
    ts.isFunctionExpression(node) ||
    ts.isMethodDeclaration(node) ||
    ts.isGetAccessorDeclaration(node) ||
    ts.isSetAccessorDeclaration(node) ||
    ts.isConstructorDeclaration(node)
  );
}

// `(x)`, `x!`, `x as T`, `<T>x`, `x satisfies T`: the expression itself.
function unwrap(expression: ts.Expression): ts.Expression {
  let current: ts.Expression = expression;

  while (
    ts.isParenthesizedExpression(current) ||
    ts.isNonNullExpression(current) ||
    ts.isAsExpression(current) ||
    ts.isTypeAssertionExpression(current) ||
    ts.isSatisfiesExpression(current)
  ) {
    current = current.expression;
  }

  return current;
}

// The outermost of the wrappers above around a node.
function outermost(node: ts.Node): ts.Node {
  let current: ts.Node = node;

  while (
    current.parent &&
    (ts.isParenthesizedExpression(current.parent) ||
      ts.isNonNullExpression(current.parent) ||
      ts.isAsExpression(current.parent) ||
      ts.isTypeAssertionExpression(current.parent) ||
      ts.isSatisfiesExpression(current.parent)) &&
    current.parent.expression === current
  ) {
    current = current.parent;
  }

  return current;
}

// Whether an identifier sits in a type, which the compiler leaves out.
function isInType(identifier: ts.Identifier): boolean {
  let current: ts.Node = identifier;

  while (current.parent) {
    const parent: ts.Node = current.parent;

    if (
      ts.isExpressionWithTypeArguments(parent) &&
      parent.expression === current
    ) {
      const clause: ts.Node = parent.parent;

      if (clause && ts.isHeritageClause(clause)) {
        // `implements X`, and an interface's `extends X`, are types.
        return (
          clause.token === ts.SyntaxKind.ImplementsKeyword ||
          ts.isInterfaceDeclaration(clause.parent)
        );
      }

      return false;
    }

    if (
      ts.isTypeNode(parent) ||
      ts.isInterfaceDeclaration(parent) ||
      ts.isTypeAliasDeclaration(parent) ||
      ts.isTypeParameterDeclaration(parent)
    ) {
      return true;
    }

    if (
      ts.isSourceFile(parent) ||
      ts.isStatement(parent) ||
      ts.isBlock(parent)
    ) {
      return false;
    }

    current = parent;
  }

  return false;
}

// Whether an identifier names something, rather than declares or labels it.
function isReference(identifier: ts.Identifier): boolean {
  const parent: ts.Node = identifier.parent;

  if (!parent) {
    return false;
  }

  if (ts.isPropertyAccessExpression(parent)) {
    return parent.name !== identifier;
  }

  if (ts.isQualifiedName(parent)) {
    return parent.right !== identifier;
  }

  if (ts.isShorthandPropertyAssignment(parent)) {
    return parent.name === identifier;
  }

  if (
    (ts.isPropertyAssignment(parent) ||
      ts.isPropertyDeclaration(parent) ||
      ts.isMethodDeclaration(parent) ||
      ts.isPropertySignature(parent) ||
      ts.isMethodSignature(parent) ||
      ts.isGetAccessorDeclaration(parent) ||
      ts.isSetAccessorDeclaration(parent) ||
      ts.isEnumMember(parent) ||
      ts.isVariableDeclaration(parent) ||
      ts.isParameter(parent) ||
      ts.isFunctionDeclaration(parent) ||
      ts.isFunctionExpression(parent) ||
      ts.isClassDeclaration(parent) ||
      ts.isClassExpression(parent) ||
      ts.isInterfaceDeclaration(parent) ||
      ts.isTypeAliasDeclaration(parent) ||
      ts.isEnumDeclaration(parent) ||
      ts.isModuleDeclaration(parent) ||
      ts.isTypeParameterDeclaration(parent) ||
      ts.isJsxAttribute(parent)) &&
    parent.name === identifier
  ) {
    return false;
  }

  if (ts.isBindingElement(parent)) {
    return parent.name !== identifier && parent.propertyName !== identifier;
  }

  if (ts.isExportSpecifier(parent)) {
    // `export { X }`: a getter for X, made with the export, never a read.
    return false;
  }

  return !(
    ts.isImportSpecifier(parent) ||
    ts.isImportClause(parent) ||
    ts.isNamespaceImport(parent) ||
    ts.isImportEqualsDeclaration(parent) ||
    ts.isNamespaceExport(parent) ||
    ts.isLabeledStatement(parent) ||
    ts.isBreakOrContinueStatement(parent) ||
    ts.isMetaProperty(parent) ||
    ts.isNamedTupleMember(parent)
  );
}

function addBindingNames(name: ts.BindingName, names: Set<string>): void {
  if (ts.isIdentifier(name)) {
    names.add(name.text);
    return;
  }

  for (const element of name.elements) {
    if (!ts.isOmittedExpression(element)) {
      addBindingNames(element.name, names);
    }
  }
}

function declaresName(statement: ts.Statement, name: string): boolean {
  if (ts.isVariableStatement(statement)) {
    const names: Set<string> = new Set();

    for (const declaration of statement.declarationList.declarations) {
      addBindingNames(declaration.name, names);
    }

    return names.has(name);
  }

  return Boolean(
    (ts.isFunctionDeclaration(statement) ||
      ts.isClassDeclaration(statement) ||
      ts.isEnumDeclaration(statement)) &&
      statement.name &&
      statement.name.text === name,
  );
}

// Whether a name is declared again between an identifier and the module.
function isShadowed(identifier: ts.Identifier): boolean {
  const name: string = identifier.text;
  let current: ts.Node | undefined = identifier.parent;

  while (current && !ts.isSourceFile(current)) {
    if (isFunctionLike(current)) {
      const names: Set<string> = new Set();

      for (const parameter of (current as ts.SignatureDeclaration).parameters) {
        addBindingNames(parameter.name, names);
      }

      if (names.has(name)) {
        return true;
      }
    }

    if (
      (ts.isFunctionExpression(current) || ts.isClassExpression(current)) &&
      current.name &&
      current.name.text === name
    ) {
      return true;
    }

    if (
      ts.isBlock(current) ||
      ts.isCaseClause(current) ||
      ts.isDefaultClause(current) ||
      ts.isModuleBlock(current)
    ) {
      for (const statement of current.statements) {
        if (declaresName(statement, name)) {
          return true;
        }
      }
    }

    if (
      (ts.isForOfStatement(current) ||
        ts.isForInStatement(current) ||
        ts.isForStatement(current)) &&
      current.initializer &&
      ts.isVariableDeclarationList(current.initializer)
    ) {
      const names: Set<string> = new Set();

      for (const declaration of current.initializer.declarations) {
        addBindingNames(declaration.name, names);
      }

      if (names.has(name)) {
        return true;
      }
    }

    if (ts.isCatchClause(current) && current.variableDeclaration) {
      const names: Set<string> = new Set();
      addBindingNames(current.variableDeclaration.name, names);

      if (names.has(name)) {
        return true;
      }
    }

    current = current.parent;
  }

  return false;
}

// How a read uses what it reads.
function readKind(node: ts.Node): LoadTimeReadKind {
  const outer: ts.Node = outermost(node);
  const parent: ts.Node = outer.parent;

  if (
    (ts.isPropertyAccessExpression(parent) ||
      ts.isElementAccessExpression(parent)) &&
    parent.expression === outer
  ) {
    return "member";
  }

  if (
    (ts.isCallExpression(parent) && parent.expression === outer) ||
    (ts.isTaggedTemplateExpression(parent) && parent.tag === outer) ||
    ts.isDecorator(parent)
  ) {
    return "call";
  }

  if (ts.isNewExpression(parent) && parent.expression === outer) {
    return "new";
  }

  if (
    ts.isExpressionWithTypeArguments(parent) &&
    parent.parent &&
    ts.isHeritageClause(parent.parent)
  ) {
    return "extends";
  }

  if (ts.isSpreadElement(parent)) {
    return "spread";
  }

  return "captured";
}

// The entity a decorated member's type names, which decorator metadata reads.
function metadataTypeName(type: ts.TypeNode | undefined): string | null {
  if (!type) {
    return null;
  }

  let named: ts.TypeNode = type;

  if (ts.isUnionTypeNode(type)) {
    const rest: Array<ts.TypeNode> = type.types.filter(
      (member: ts.TypeNode): boolean => {
        return !(
          member.kind === ts.SyntaxKind.UndefinedKeyword ||
          (ts.isLiteralTypeNode(member) &&
            member.literal.kind === ts.SyntaxKind.NullKeyword)
        );
      },
    );

    if (rest.length !== 1) {
      return null;
    }

    named = rest[0] as ts.TypeNode;
  }

  if (!ts.isTypeReferenceNode(named)) {
    return null;
  }

  let entity: ts.EntityName = named.typeName;

  while (ts.isQualifiedName(entity)) {
    entity = entity.left;
  }

  return entity.text;
}

// The names decorator metadata reads in a class: its decorated members' types.
function metadataNames(classNode: ts.ClassLikeDeclaration): Array<string> {
  const names: Array<string> = [];
  const add: (type: ts.TypeNode | undefined) => void = (
    type: ts.TypeNode | undefined,
  ): void => {
    const name: string | null = metadataTypeName(type);

    if (name) {
      names.push(name);
    }
  };
  const classDecorated: boolean =
    (ts.getDecorators(classNode) || []).length > 0;

  for (const member of classNode.members) {
    const decorated: boolean =
      ts.canHaveDecorators(member) &&
      (ts.getDecorators(member) || []).length > 0;
    const parameters: ReadonlyArray<ts.ParameterDeclaration> =
      ts.isMethodDeclaration(member) ||
      ts.isConstructorDeclaration(member) ||
      ts.isSetAccessorDeclaration(member)
        ? member.parameters
        : [];
    const parameterDecorated: boolean = parameters.some(
      (parameter: ts.ParameterDeclaration): boolean => {
        return (ts.getDecorators(parameter) || []).length > 0;
      },
    );

    if (
      !decorated &&
      !parameterDecorated &&
      !(ts.isConstructorDeclaration(member) && classDecorated)
    ) {
      continue;
    }

    if (
      ts.isPropertyDeclaration(member) ||
      ts.isGetAccessorDeclaration(member)
    ) {
      add(member.type);
    }

    for (const parameter of parameters) {
      add(parameter.type);
    }

    if (ts.isMethodDeclaration(member)) {
      add(member.type);
    }
  }

  return names;
}

function resolveSpecifier(
  fromFile: string,
  specifier: string,
  known: ReadonlySet<string>,
): string | null {
  let base: string;

  if (specifier.startsWith(".")) {
    base = path.posix.normalize(
      path.posix.join(path.posix.dirname(fromFile), specifier),
    );
  } else if (specifier.startsWith("Common/")) {
    base = specifier.slice("Common/".length);
  } else {
    return null;
  }

  for (const candidate of [
    `${base}.ts`,
    `${base}.tsx`,
    `${base}/index.ts`,
    `${base}/Index.ts`,
    `${base}/index.tsx`,
    base,
  ]) {
    if (known.has(candidate)) {
      return candidate;
    }
  }

  return null;
}

function parseModule(
  file: string,
  source: string,
  known: ReadonlySet<string>,
): ParsedModule {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.ES2018,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const imports: Map<string, ImportBinding> = new Map();
  const exports: Map<string, ExportEntry> = new Map();
  const declarations: Map<string, ts.Node> = new Map();
  const localExports: Array<{ local: string; exported: string }> = [];
  const ordered: Array<
    | { kind: "import"; target: string | null; names: Array<string> }
    | { kind: "side-effect"; target: string | null }
    | { kind: "re-export"; target: string | null; names: Array<string> }
  > = [];

  for (const statement of sourceFile.statements) {
    if (ts.isImportDeclaration(statement)) {
      const target: string | null = resolveSpecifier(
        file,
        (statement.moduleSpecifier as ts.StringLiteral).text,
        known,
      );
      const clause: ts.ImportClause | undefined = statement.importClause;

      if (!clause) {
        ordered.push({ kind: "side-effect", target });
        continue;
      }

      if (clause.isTypeOnly) {
        continue;
      }

      const names: Array<string> = [];

      if (clause.name) {
        imports.set(clause.name.text, {
          target,
          exportName: "default",
          kind: "default",
        });
        names.push(clause.name.text);
      }

      if (clause.namedBindings && ts.isNamespaceImport(clause.namedBindings)) {
        imports.set(clause.namedBindings.name.text, {
          target,
          exportName: "*",
          kind: "namespace",
        });
        names.push(clause.namedBindings.name.text);
      } else if (clause.namedBindings) {
        for (const element of clause.namedBindings.elements) {
          if (element.isTypeOnly) {
            continue;
          }

          imports.set(element.name.text, {
            target,
            exportName: (element.propertyName || element.name).text,
            kind: "named",
          });
          names.push(element.name.text);
        }
      }

      ordered.push({ kind: "import", target, names });
    } else if (
      ts.isImportEqualsDeclaration(statement) &&
      ts.isExternalModuleReference(statement.moduleReference) &&
      !statement.isTypeOnly
    ) {
      const target: string | null = resolveSpecifier(
        file,
        (statement.moduleReference.expression as ts.StringLiteral).text,
        known,
      );
      imports.set(statement.name.text, {
        target,
        exportName: "*",
        kind: "namespace",
      });
      ordered.push({ kind: "import", target, names: [statement.name.text] });
    } else if (ts.isExportDeclaration(statement)) {
      if (statement.isTypeOnly) {
        continue;
      }

      if (statement.moduleSpecifier) {
        const target: string | null = resolveSpecifier(
          file,
          (statement.moduleSpecifier as ts.StringLiteral).text,
          known,
        );

        if (!statement.exportClause) {
          // `export *`: copied as that module is when it is reached.
          ordered.push({ kind: "re-export", target, names: [] });
          continue;
        }

        if (ts.isNamespaceExport(statement.exportClause)) {
          exports.set(statement.exportClause.name.text, {
            reExport: { target, exportName: "*" },
          });
          ordered.push({
            kind: "re-export",
            target,
            names: [statement.exportClause.name.text],
          });
          continue;
        }

        const names: Array<string> = [];

        for (const element of statement.exportClause.elements) {
          if (element.isTypeOnly) {
            continue;
          }

          exports.set(element.name.text, {
            reExport: {
              target,
              exportName: (element.propertyName || element.name).text,
            },
          });
          names.push(element.name.text);
        }

        if (names.length > 0) {
          ordered.push({ kind: "re-export", target, names });
        }
      } else if (
        statement.exportClause &&
        ts.isNamedExports(statement.exportClause)
      ) {
        for (const element of statement.exportClause.elements) {
          if (!element.isTypeOnly) {
            localExports.push({
              local: (element.propertyName || element.name).text,
              exported: element.name.text,
            });
          }
        }
      }
    } else if (
      ts.isFunctionDeclaration(statement) ||
      ts.isClassDeclaration(statement)
    ) {
      if (statement.name) {
        declarations.set(statement.name.text, statement);
      }

      if (hasModifier(statement, ts.SyntaxKind.ExportKeyword)) {
        const exportedAs: string | undefined = hasModifier(
          statement,
          ts.SyntaxKind.DefaultKeyword,
        )
          ? "default"
          : statement.name?.text;

        if (exportedAs) {
          exports.set(exportedAs, { node: statement });
        }
      }
    } else if (ts.isEnumDeclaration(statement)) {
      declarations.set(statement.name.text, statement);

      if (hasModifier(statement, ts.SyntaxKind.ExportKeyword)) {
        exports.set(statement.name.text, { node: statement });
      }
    } else if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (ts.isIdentifier(declaration.name)) {
          declarations.set(declaration.name.text, declaration);

          if (hasModifier(statement, ts.SyntaxKind.ExportKeyword)) {
            exports.set(declaration.name.text, { node: declaration });
          }
        }
      }
    } else if (ts.isExportAssignment(statement) && !statement.isExportEquals) {
      const expression: ts.Expression = unwrap(statement.expression);

      exports.set(
        "default",
        ts.isIdentifier(expression)
          ? { local: expression.text }
          : { node: statement },
      );
    }
  }

  for (const localExport of localExports) {
    const binding: ImportBinding | undefined = imports.get(localExport.local);

    exports.set(
      localExport.exported,
      binding
        ? {
            reExport: {
              target: binding.target,
              exportName: binding.exportName,
            },
            viaImport: localExport.local,
          }
        : { local: localExport.local },
    );
  }

  // The imports the CommonJS keeps: those of a name used as a value.
  const usedAsValue: Set<string> = new Set();

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isIdentifier(node)) {
      if (imports.has(node.text) && isReference(node) && !isInType(node)) {
        usedAsValue.add(node.text);
      }

      return;
    }

    if (ts.isClassDeclaration(node) || ts.isClassExpression(node)) {
      for (const name of metadataNames(node)) {
        if (imports.has(name)) {
          usedAsValue.add(name);
        }
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  for (const localExport of localExports) {
    if (imports.has(localExport.local)) {
      usedAsValue.add(localExport.local);
    }
  }

  const requires: Array<EmittedRequire> = [];

  for (const item of ordered) {
    if (!item.target) {
      continue;
    }

    if (item.kind === "import") {
      if (
        item.names.some((name: string): boolean => {
          return usedAsValue.has(name);
        })
      ) {
        requires.push({
          target: item.target,
          kind: "import",
          names: item.names,
        });
      }
    } else if (item.kind === "side-effect") {
      requires.push({ target: item.target, kind: "side-effect", names: [] });
    } else {
      requires.push({
        target: item.target,
        kind: "re-export",
        names: item.names,
      });
    }
  }

  return { file, sourceFile, imports, requires, exports, declarations };
}

// The strongly connected parts of a graph (Tarjan's, without recursion).
function stronglyConnected(
  nodes: ReadonlyArray<string>,
  edgesOf: (node: string) => ReadonlyArray<string>,
): Map<string, Array<string>> {
  const index: Map<string, number> = new Map();
  const low: Map<string, number> = new Map();
  const onStack: Set<string> = new Set();
  const stack: Array<string> = [];
  const componentOf: Map<string, Array<string>> = new Map();
  // The nodes being explored, each with the next of its edges to follow.
  const work: Array<{
    node: string;
    next: number;
    edges: ReadonlyArray<string>;
  }> = [];
  const open: (node: string) => void = (node: string): void => {
    index.set(node, index.size);
    low.set(node, index.get(node)!);
    stack.push(node);
    onStack.add(node);
    work.push({ node, next: 0, edges: edgesOf(node) });
  };

  for (const start of nodes) {
    if (index.has(start)) {
      continue;
    }

    open(start);

    while (work.length > 0) {
      const frame: {
        node: string;
        next: number;
        edges: ReadonlyArray<string>;
      } = work[work.length - 1]!;

      if (frame.next < frame.edges.length) {
        const successor: string = frame.edges[frame.next]!;
        frame.next++;

        if (!index.has(successor)) {
          open(successor);
        } else if (onStack.has(successor)) {
          low.set(
            frame.node,
            Math.min(low.get(frame.node)!, index.get(successor)!),
          );
        }

        continue;
      }

      work.pop();

      if (work.length > 0) {
        const caller: string = work[work.length - 1]!.node;
        low.set(caller, Math.min(low.get(caller)!, low.get(frame.node)!));
      }

      if (low.get(frame.node) === index.get(frame.node)) {
        const component: Array<string> = [];
        let member: string;

        do {
          member = stack.pop()!;
          onStack.delete(member);
          component.push(member);
        } while (member !== frame.node);

        for (const node of component) {
          componentOf.set(node, component);
        }
      }
    }
  }

  return componentOf;
}

export default class ModuleLoadReads {
  private readonly files: ModuleFiles;
  private readonly known: ReadonlySet<string>;
  // Each module's requires, as read from its file.
  private readonly edges: Map<string, ReadonlyArray<string>> = new Map();
  // The modules of a cycle, parsed whole; read again only when replaced.
  private readonly parsed: Map<string, ParsedModule> = new Map();

  public constructor(files: ModuleFiles) {
    this.files = files;
    this.known = new Set(files.list());

    /*
     * Only the requires are kept of each module: a syntax tree of every
     * module at once held over 2 GB. The modules of a cycle are parsed again,
     * and kept, when they are scanned.
     */
    for (const file of files.list()) {
      this.edges.set(file, this.requiresOf(file, files.read(file)));
    }
  }

  public static ofCommon(): ModuleLoadReads {
    return new ModuleLoadReads(commonModuleFiles());
  }

  public getModuleCount(): number {
    return this.known.size;
  }

  /*
   * Every read, as a module loads, of a module of its own cycle - with
   * these modules' sources in place of their files, when given, as if they
   * read so.
   */
  public scan(replaced: Record<string, string> = {}): LoadTimeReadsScan {
    const replacements: Map<string, ParsedModule> = new Map();

    for (const [file, source] of Object.entries(replaced)) {
      if (!this.known.has(file)) {
        throw new Error(`No module ${file} to replace`);
      }

      replacements.set(file, parseModule(file, source, this.known));
    }

    const edgesOf: (file: string) => ReadonlyArray<string> = (
      file: string,
    ): ReadonlyArray<string> => {
      const replacement: ParsedModule | undefined = replacements.get(file);

      return replacement
        ? this.requireTargets(replacement)
        : this.edges.get(file) || [];
    };

    const cycles: Map<string, Array<string>> = stronglyConnected(
      [...this.known],
      edgesOf,
    );
    const isInCycle: (file: string) => boolean = (file: string): boolean => {
      return (
        (cycles.get(file) || []).length > 1 || edgesOf(file).includes(file)
      );
    };
    const sameCycle: (a: string, b: string) => boolean = (
      a: string,
      b: string,
    ): boolean => {
      return cycles.get(a) === cycles.get(b);
    };
    const moduleOf: (file: string) => ParsedModule = (
      file: string,
    ): ParsedModule => {
      return replacements.get(file) || this.parse(file);
    };

    const earlyExports: Map<string, ReadonlySet<string>> = new Map();
    const getEarlyExports: (file: string) => ReadonlySet<string> = (
      file: string,
    ): ReadonlySet<string> => {
      let early: ReadonlySet<string> | undefined = earlyExports.get(file);

      if (!early) {
        early = this.findEarlyExports(moduleOf(file), sameCycle);
        earlyExports.set(file, early);
      }

      return early;
    };

    const walker: LoadTimeWalker = new LoadTimeWalker({
      moduleOf,
      sameCycle,
      getEarlyExports,
    });

    for (const file of this.known) {
      if (isInCycle(file)) {
        walker.schedule(moduleOf(file), {
          kind: "top",
          node: moduleOf(file).sourceFile,
          via: `load of ${file}`,
          root: file,
        });
      }
    }

    walker.run();

    return {
      reads: walker.reads,
      getCycle: (file: string): ReadonlyArray<string> => {
        return cycles.get(file) || [file];
      },
    };
  }

  private requiresOf(file: string, source: string): ReadonlyArray<string> {
    return this.requireTargets(parseModule(file, source, this.known));
  }

  private requireTargets(parsed: ParsedModule): ReadonlyArray<string> {
    return [
      ...new Set(
        parsed.requires.map((required: EmittedRequire): string => {
          return required.target;
        }),
      ),
    ];
  }

  private parse(file: string): ParsedModule {
    let parsed: ParsedModule | undefined = this.parsed.get(file);

    if (!parsed) {
      parsed = parseModule(file, this.files.read(file), this.known);
      this.parsed.set(file, parsed);
    }

    return parsed;
  }

  /*
   * The exports a module has before its first require of a module of its
   * own cycle, which is as far as a module of the cycle can find it loaded:
   * a function declaration's (the CommonJS assigns those first), and a
   * re-export of a module outside the cycle made before then (its getter is
   * defined with its require).
   */
  private findEarlyExports(
    parsed: ParsedModule,
    sameCycle: (a: string, b: string) => boolean,
  ): ReadonlySet<string> {
    const early: Set<string> = new Set();

    for (const [name, entry] of parsed.exports) {
      const declaration: ts.Node | undefined =
        entry.node ||
        (entry.local ? parsed.declarations.get(entry.local) : undefined);

      if (
        declaration &&
        ts.isFunctionDeclaration(declaration) &&
        declaration.body &&
        !(entry.local && name === "default")
      ) {
        early.add(name);
      }
    }

    for (const required of parsed.requires) {
      if (sameCycle(required.target, parsed.file)) {
        break;
      }

      if (required.kind === "re-export") {
        for (const name of required.names) {
          early.add(name);
        }
      }

      if (required.kind === "import") {
        for (const [name, entry] of parsed.exports) {
          if (entry.viaImport && required.names.includes(entry.viaImport)) {
            early.add(name);
          }
        }
      }
    }

    return early;
  }
}

interface WalkerContext {
  moduleOf: (file: string) => ParsedModule;
  sameCycle: (a: string, b: string) => boolean;
  getEarlyExports: (file: string) => ReadonlySet<string>;
}

// Walks the code that runs as modules load, and finds its reads.
class LoadTimeWalker {
  public readonly reads: Array<LoadTimeRead> = [];
  private readonly context: WalkerContext;
  private readonly queue: Array<{ module: ParsedModule; entry: Entry }> = [];
  private readonly scheduled: Set<string> = new Set();
  private readonly found: Set<string> = new Set();

  public constructor(context: WalkerContext) {
    this.context = context;
  }

  public schedule(module: ParsedModule, entry: Entry): void {
    const key: string = `${module.file}#${entry.kind}#${entry.node.pos}#${entry.root}`;

    if (this.scheduled.has(key)) {
      return;
    }

    this.scheduled.add(key);
    this.queue.push({ module, entry });
  }

  public run(): void {
    while (this.queue.length > 0) {
      const next: { module: ParsedModule; entry: Entry } = this.queue.shift()!;
      this.walkEntry(next.module, next.entry);
    }
  }

  private walkEntry(module: ParsedModule, entry: Entry): void {
    const context: VisitContext = {
      module,
      root: entry.root,
      via: entry.via,
      classNode: entry.classNode,
      isStatic: entry.isStatic === true,
    };

    if (entry.kind === "top") {
      for (const statement of module.sourceFile.statements) {
        this.visit(statement, context);
      }

      return;
    }

    if (entry.kind === "function") {
      const fn: ts.SignatureDeclaration & { body?: ts.Node | undefined } =
        entry.node as ts.SignatureDeclaration & { body?: ts.Node | undefined };

      for (const parameter of fn.parameters) {
        if (parameter.initializer) {
          this.visit(parameter.initializer, context);
        }
      }

      if (fn.body) {
        if (ts.isBlock(fn.body)) {
          for (const statement of fn.body.statements) {
            this.visit(statement, context);
          }
        } else {
          this.visit(fn.body, context);
        }
      }

      return;
    }

    // A class made as a module loads: its fields, its constructor, its base's.
    const classNode: ts.ClassLikeDeclaration =
      entry.node as ts.ClassLikeDeclaration;
    const inClass: VisitContext = { ...context, classNode, isStatic: false };

    for (const member of classNode.members) {
      if (
        ts.isPropertyDeclaration(member) &&
        !isStaticMember(member) &&
        member.initializer
      ) {
        this.visit(member.initializer, inClass);
      }

      if (ts.isConstructorDeclaration(member) && member.body) {
        this.schedule(module, {
          kind: "function",
          node: member,
          via: entry.via,
          root: entry.root,
          classNode,
          isStatic: false,
        });
      }
    }

    const base: {
      module: ParsedModule;
      classNode: ts.ClassLikeDeclaration;
    } | null = this.baseOf(module, classNode);

    if (base) {
      this.schedule(base.module, {
        kind: "new",
        node: base.classNode,
        via: `${entry.via} (its base class)`,
        root: entry.root,
      });
    }
  }

  private visit(node: ts.Node, context: VisitContext): void {
    if (ts.isIdentifier(node)) {
      this.checkRead(node, context);
      return;
    }

    if (isFunctionLike(node)) {
      // Runs when it is called, unless something below calls it now.
      return;
    }

    if (ts.isClassDeclaration(node) || ts.isClassExpression(node)) {
      this.visitClassDefinition(node, context);
      return;
    }

    if (
      (ts.isTypeNode(node) && !ts.isExpressionWithTypeArguments(node)) ||
      ts.isInterfaceDeclaration(node) ||
      ts.isTypeAliasDeclaration(node) ||
      ts.isImportDeclaration(node) ||
      ts.isExportDeclaration(node) ||
      ts.isImportEqualsDeclaration(node) ||
      (ts.isModuleDeclaration(node) &&
        hasModifier(node, ts.SyntaxKind.DeclareKeyword))
    ) {
      return;
    }

    if (ts.isCallExpression(node)) {
      this.followCall(node, context);
    }

    if (ts.isNewExpression(node)) {
      this.followNew(node, context);
    }

    ts.forEachChild(node, (child: ts.Node): void => {
      this.visit(child, context);
    });
  }

  // What runs as a class is defined: decorators, `extends`, static members.
  private visitClassDefinition(
    classNode: ts.ClassLikeDeclaration,
    context: VisitContext,
  ): void {
    for (const decorator of ts.getDecorators(classNode) || []) {
      this.visit(decorator.expression, context);
    }

    for (const clause of classNode.heritageClauses || []) {
      if (clause.token === ts.SyntaxKind.ExtendsKeyword) {
        for (const type of clause.types) {
          this.visit(type.expression, context);
        }
      }
    }

    const inClass: VisitContext = { ...context, classNode, isStatic: true };

    for (const member of classNode.members) {
      if (ts.canHaveDecorators(member)) {
        for (const decorator of ts.getDecorators(member) || []) {
          this.visit(decorator.expression, context);
        }
      }

      if (
        ts.isMethodDeclaration(member) ||
        ts.isConstructorDeclaration(member) ||
        ts.isSetAccessorDeclaration(member)
      ) {
        for (const parameter of member.parameters) {
          for (const decorator of ts.getDecorators(parameter) || []) {
            this.visit(decorator.expression, context);
          }
        }
      }

      if (member.name && ts.isComputedPropertyName(member.name)) {
        this.visit(member.name.expression, context);
      }

      if (
        ts.isPropertyDeclaration(member) &&
        isStaticMember(member) &&
        member.initializer
      ) {
        this.visit(member.initializer, inClass);
      }

      if (ts.isClassStaticBlockDeclaration(member)) {
        this.visit(member.body, inClass);
      }
    }
  }

  private followCall(call: ts.CallExpression, context: VisitContext): void {
    const callee: ts.Expression = unwrap(call.expression);
    const { module } = context;

    if (ts.isIdentifier(callee) && !isShadowed(callee)) {
      const local: ts.Node | null = this.localFunction(module, callee.text);

      if (local) {
        this.scheduleFunction(
          module,
          local,
          `${context.via} > ${callee.text}()`,
          context,
        );
      }

      this.followImport(
        callee,
        `${context.via} > ${callee.text}()`,
        "call",
        null,
        context,
      );
    }

    if (ts.isArrowFunction(callee) || ts.isFunctionExpression(callee)) {
      this.scheduleFunction(
        module,
        callee,
        `${context.via} > (function)()`,
        context,
        true,
      );
    }

    if (!ts.isPropertyAccessExpression(callee)) {
      return;
    }

    const object: ts.Expression = unwrap(callee.expression);
    const method: string = callee.name.text;

    if (ts.isIdentifier(object) && !isShadowed(object)) {
      const localClass: ts.ClassLikeDeclaration | null = this.localClass(
        module,
        object.text,
      );

      if (localClass) {
        const found: Member | null = this.findMember(
          module,
          localClass,
          method,
          true,
        );

        if (found) {
          this.schedule(module, {
            kind: "function",
            node: found.member,
            via: `${context.via} > ${object.text}.${method}()`,
            root: context.root,
            classNode: found.classNode,
            isStatic: true,
          });
        }
      }

      this.followImport(
        object,
        `${context.via} > ${object.text}.${method}()`,
        "member-call",
        method,
        context,
      );
    }

    if (object.kind === ts.SyntaxKind.ThisKeyword && context.classNode) {
      const found: Member | null =
        this.findMember(module, context.classNode, method, context.isStatic) ||
        this.findMember(module, context.classNode, method, !context.isStatic);

      if (found) {
        this.schedule(module, {
          kind: "function",
          node: found.member,
          via: `${context.via} > this.${method}()`,
          root: context.root,
          classNode: found.classNode,
          isStatic: isStaticMember(found.member),
        });
      }
    }

    const isArrayFrom: boolean =
      ts.isIdentifier(object) && object.text === "Array" && method === "from";

    if (!CALLING_METHODS.has(method) && !isArrayFrom) {
      return;
    }

    for (const argument of call.arguments) {
      const callback: ts.Expression = unwrap(argument);

      if (ts.isArrowFunction(callback) || ts.isFunctionExpression(callback)) {
        this.scheduleFunction(
          module,
          callback,
          `${context.via} > .${method}(callback)`,
          context,
          true,
        );
      }

      if (ts.isIdentifier(callback) && !isShadowed(callback)) {
        const local: ts.Node | null = this.localFunction(module, callback.text);

        if (local) {
          this.scheduleFunction(
            module,
            local,
            `${context.via} > .${method}(${callback.text})`,
            context,
          );
        }

        this.followImport(
          callback,
          `${context.via} > .${method}(${callback.text})`,
          "call",
          null,
          context,
        );
      }
    }
  }

  private followNew(expression: ts.NewExpression, context: VisitContext): void {
    const callee: ts.Expression = unwrap(expression.expression);

    if (ts.isClassExpression(callee)) {
      this.schedule(context.module, {
        kind: "new",
        node: callee,
        via: `${context.via} > new (class)()`,
        root: context.root,
      });
      return;
    }

    if (!ts.isIdentifier(callee) || isShadowed(callee)) {
      return;
    }

    const localClass: ts.ClassLikeDeclaration | null = this.localClass(
      context.module,
      callee.text,
    );

    if (localClass) {
      this.schedule(context.module, {
        kind: "new",
        node: localClass,
        via: `${context.via} > new ${callee.text}()`,
        root: context.root,
      });
    }

    this.followImport(
      callee,
      `${context.via} > new ${callee.text}()`,
      "new",
      null,
      context,
    );
  }

  private scheduleFunction(
    module: ParsedModule,
    fn: ts.Node,
    via: string,
    context: VisitContext,
    keepClass: boolean = false,
  ): void {
    this.schedule(module, {
      kind: "function",
      node: fn,
      via,
      root: context.root,
      classNode: keepClass ? context.classNode : undefined,
      isStatic: keepClass ? context.isStatic : false,
    });
  }

  /*
   * A call, a `new` or a method call, as a module loads, of what another
   * module of the same cycle exports: what it runs, runs then.
   */
  private followImport(
    identifier: ts.Identifier,
    via: string,
    how: "call" | "new" | "member-call",
    memberName: string | null,
    context: VisitContext,
  ): void {
    const binding: ImportBinding | undefined = context.module.imports.get(
      identifier.text,
    );

    if (
      !binding ||
      !binding.target ||
      !this.context.sameCycle(binding.target, context.module.file)
    ) {
      return;
    }

    let exportName: string = binding.exportName;
    let kind: "call" | "new" | "member-call" = how;
    let member: string | null = memberName;

    if (binding.kind === "namespace") {
      if (!memberName) {
        return;
      }

      exportName = memberName;
      member = null;
      kind = how === "member-call" ? "call" : how;
    }

    const resolved: { module: ParsedModule; node: ts.Node } | null =
      this.resolveExport(binding.target, exportName);

    if (!resolved) {
      return;
    }

    const node: ts.Node = resolved.node;

    if (kind === "call") {
      const fn: ts.Node | null = this.functionOf(node);

      if (fn) {
        this.schedule(resolved.module, {
          kind: "function",
          node: fn,
          via,
          root: context.root,
        });
      }

      return;
    }

    if (kind === "new") {
      if (ts.isClassDeclaration(node)) {
        this.schedule(resolved.module, {
          kind: "new",
          node,
          via,
          root: context.root,
        });
      }

      return;
    }

    if (!member) {
      return;
    }

    // A static method of a class it exports.
    if (ts.isClassDeclaration(node)) {
      const found: Member | null = this.findMember(
        resolved.module,
        node,
        member,
        true,
      );

      if (found) {
        this.schedule(resolved.module, {
          kind: "function",
          node: found.member,
          via,
          root: context.root,
          classNode: found.classNode,
          isStatic: true,
        });
      }

      return;
    }

    // A method of an object it exports: an instance it makes, or a literal.
    let value: ts.Expression | undefined;

    if (ts.isVariableDeclaration(node) && node.initializer) {
      value = unwrap(node.initializer);
    } else if (ts.isExportAssignment(node)) {
      value = unwrap(node.expression);
    }

    if (!value) {
      return;
    }

    if (
      ts.isNewExpression(value) &&
      ts.isIdentifier(unwrap(value.expression))
    ) {
      const instanceClass: ts.ClassLikeDeclaration | null = this.localClass(
        resolved.module,
        (unwrap(value.expression) as ts.Identifier).text,
      );
      const found: Member | null = instanceClass
        ? this.findMember(resolved.module, instanceClass, member, false)
        : null;

      if (found) {
        this.schedule(resolved.module, {
          kind: "function",
          node: found.member,
          via,
          root: context.root,
          classNode: found.classNode,
          isStatic: false,
        });
      }

      return;
    }

    if (ts.isObjectLiteralExpression(value)) {
      for (const property of value.properties) {
        if (
          !property.name ||
          !ts.isIdentifier(property.name) ||
          property.name.text !== member
        ) {
          continue;
        }

        const fn: ts.Node | null = ts.isMethodDeclaration(property)
          ? property
          : ts.isPropertyAssignment(property)
            ? this.functionOf(property)
            : null;

        if (fn) {
          this.schedule(resolved.module, {
            kind: "function",
            node: fn,
            via,
            root: context.root,
          });
        }
      }
    }
  }

  private checkRead(identifier: ts.Identifier, context: VisitContext): void {
    const { module } = context;
    const binding: ImportBinding | undefined = module.imports.get(
      identifier.text,
    );

    if (
      !binding ||
      !binding.target ||
      !isReference(identifier) ||
      isInType(identifier) ||
      isShadowed(identifier)
    ) {
      return;
    }

    /*
     * Undefined only while the exporting module is loading, and only a
     * module of the same cycle can be: one that loads it, and that it loads.
     * The load that runs the code is of that cycle too, or it never sees
     * the exporting module half loaded.
     */
    if (
      !this.context.sameCycle(binding.target, module.file) ||
      !this.context.sameCycle(context.root, module.file)
    ) {
      return;
    }

    let exportName: string = binding.exportName;
    let kind: LoadTimeReadKind = readKind(identifier);

    if (binding.kind === "namespace") {
      const outer: ts.Node = outermost(identifier);

      if (
        !ts.isPropertyAccessExpression(outer.parent) ||
        outer.parent.expression !== outer
      ) {
        // The namespace object itself: there from the start.
        return;
      }

      exportName = outer.parent.name.text;
      kind = readKind(outer.parent);
    }

    if (this.context.getEarlyExports(binding.target).has(exportName)) {
      return;
    }

    const line: number =
      module.sourceFile.getLineAndCharacterOfPosition(identifier.getStart())
        .line + 1;
    // Each read once, by the first load found to run it.
    const key: string = `${module.file}:${identifier.getStart()}`;

    if (this.found.has(key)) {
      return;
    }

    this.found.add(key);
    this.reads.push({
      file: module.file,
      line,
      name: identifier.text,
      exportName,
      from: binding.target,
      kind,
      via: context.via,
    });
  }

  private localFunction(module: ParsedModule, name: string): ts.Node | null {
    const declaration: ts.Node | undefined = module.declarations.get(name);

    return declaration ? this.functionOf(declaration) : null;
  }

  // The function a declaration is: a function's, or a const's arrow function.
  private functionOf(declaration: ts.Node): ts.Node | null {
    if (ts.isFunctionDeclaration(declaration) && declaration.body) {
      return declaration;
    }

    if (
      (ts.isVariableDeclaration(declaration) ||
        ts.isPropertyAssignment(declaration)) &&
      declaration.initializer
    ) {
      const value: ts.Expression = unwrap(declaration.initializer);

      if (ts.isArrowFunction(value) || ts.isFunctionExpression(value)) {
        return value;
      }
    }

    return null;
  }

  private localClass(
    module: ParsedModule,
    name: string,
  ): ts.ClassLikeDeclaration | null {
    const declaration: ts.Node | undefined = module.declarations.get(name);

    if (!declaration) {
      return null;
    }

    if (ts.isClassDeclaration(declaration)) {
      return declaration;
    }

    if (ts.isVariableDeclaration(declaration) && declaration.initializer) {
      const value: ts.Expression = unwrap(declaration.initializer);

      if (ts.isClassExpression(value)) {
        return value;
      }
    }

    return null;
  }

  private findMember(
    module: ParsedModule,
    classNode: ts.ClassLikeDeclaration,
    name: string,
    wantStatic: boolean,
  ): Member | null {
    for (const member of classNode.members) {
      if (
        member.name &&
        (ts.isIdentifier(member.name) || ts.isStringLiteral(member.name)) &&
        member.name.text === name &&
        isStaticMember(member) === wantStatic &&
        (ts.isMethodDeclaration(member) ||
          ts.isGetAccessorDeclaration(member)) &&
        member.body
      ) {
        return { member, classNode };
      }
    }

    const base: {
      module: ParsedModule;
      classNode: ts.ClassLikeDeclaration;
    } | null = this.baseOf(module, classNode);

    if (base) {
      return this.findMember(base.module, base.classNode, name, wantStatic);
    }

    return null;
  }

  // The class a class extends, when it is of this module or of its cycle.
  private baseOf(
    module: ParsedModule,
    classNode: ts.ClassLikeDeclaration,
  ): { module: ParsedModule; classNode: ts.ClassLikeDeclaration } | null {
    for (const clause of classNode.heritageClauses || []) {
      if (clause.token !== ts.SyntaxKind.ExtendsKeyword || !clause.types[0]) {
        continue;
      }

      const base: ts.Expression = unwrap(clause.types[0].expression);

      if (!ts.isIdentifier(base)) {
        return null;
      }

      const local: ts.ClassLikeDeclaration | null = this.localClass(
        module,
        base.text,
      );

      if (local) {
        return { module, classNode: local };
      }

      const binding: ImportBinding | undefined = module.imports.get(base.text);

      if (
        binding &&
        binding.target &&
        this.context.sameCycle(binding.target, module.file)
      ) {
        const resolved: { module: ParsedModule; node: ts.Node } | null =
          this.resolveExport(binding.target, binding.exportName);

        if (resolved && ts.isClassDeclaration(resolved.node)) {
          return { module: resolved.module, classNode: resolved.node };
        }
      }
    }

    return null;
  }

  // What an export of a module of the cycle is declared as.
  private resolveExport(
    file: string,
    exportName: string,
    depth: number = 0,
  ): { module: ParsedModule; node: ts.Node } | null {
    if (depth > 16) {
      return null;
    }

    const module: ParsedModule = this.context.moduleOf(file);
    const entry: ExportEntry | undefined = module.exports.get(exportName);

    if (!entry) {
      return null;
    }

    if (entry.reExport) {
      const target: string | null = entry.reExport.target;

      if (!target || !this.context.sameCycle(target, file)) {
        return null;
      }

      return this.resolveExport(target, entry.reExport.exportName, depth + 1);
    }

    const node: ts.Node | undefined =
      entry.node ||
      (entry.local ? module.declarations.get(entry.local) : undefined);

    return node ? { module, node } : null;
  }
}

interface VisitContext {
  module: ParsedModule;
  root: string;
  via: string;
  classNode?: ts.ClassLikeDeclaration | undefined;
  isStatic: boolean;
}

interface Member {
  member: ts.ClassElement;
  classNode: ts.ClassLikeDeclaration;
}

// A read, as the guard says it: where, what, from where, and how it runs.
export function describeLoadTimeRead(read: LoadTimeRead): string {
  const what: string =
    read.exportName === read.name || read.exportName === "default"
      ? read.name
      : `${read.name} (its ${read.exportName})`;

  return `${read.file}:${read.line} reads ${what} of ${read.from} as it loads (${read.kind}; ${read.via})`;
}
