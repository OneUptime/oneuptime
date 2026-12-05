"use strict";

/*
 * Every environment variable name OneUptime's server code reads, found with
 * TypeScript's parser rather than a regular expression, for
 * ComposeSettingsByName.test.js (#12878):
 *
 *   process.env.NAME, process.env["NAME"], const { NAME } = process.env;
 *   process.env[CONSTANT]                 a string constant, or an enum member;
 *   process.env[`PREFIX_${name}`]         inside a function: a reader of its
 *                                         parameter, resolved at each call,
 *                                         through readers of readers;
 *   process.env[data.name]                a reader of a parameter's property,
 *                                         resolved from the object literal
 *                                         (or constant holding one) passed;
 *   for (const name of LIST) process.env[name]   a constant array;
 *   env[NAME], envSource[NAME]            an object standing in for
 *                                         process.env (options.env, this.env).
 *
 * A reader is looked up by name in the file that calls it first, then among
 * the readers other files export. What it cannot resolve - a name built at
 * run time - it returns in `unresolved`, for the test to account for.
 * Only files that mention an environment object, or call a reader, are
 * parsed: a few hundred of the server's ten thousand.
 */
const fs = require("fs");
const path = require("path");

/*
 * Text as a RegExp literal: every character a pattern reads as syntax,
 * backslashes included, as Common's escapeRegExp does: these plain
 * JavaScript helpers cannot import it.
 */
function escapeRegExp(text) {
  return text.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
}

const CONSTANT =
  /\bconst\s+([A-Za-z_$][\w$]*)\s*(?::\s*string\s*)?=\s*(["'`])([A-Za-z_][A-Za-z0-9_]*)\2/g;

function isProcessEnv(ts, node) {
  return (
    ts.isPropertyAccessExpression(node) &&
    node.name.text === "env" &&
    ts.isIdentifier(node.expression) &&
    node.expression.text === "process"
  );
}

// process.env, or an object standing in for it: this.env, options.env, a
// parameter or const named env / envSource / environment, or a const whose
// initializer mentions process.env.
const ENV_HOLDER = /^(env|envSource|environment|processEnv|sourceEnv)$/;
function isEnvObject(ts, node, declarations) {
  if (isProcessEnv(ts, node)) return true;
  if (ts.isPropertyAccessExpression(node) && ENV_HOLDER.test(node.name.text))
    return true;
  if (ts.isIdentifier(node)) {
    if (ENV_HOLDER.test(node.text)) return true;
    const init = declarations && declarations.get(node.text);
    if (init && /process\.env\b/.test(init.getText())) return true;
  }
  return false;
}

function isFunctionLike(ts, node) {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isArrowFunction(node) ||
    ts.isFunctionExpression(node) ||
    ts.isMethodDeclaration(node)
  );
}

function functionNameOf(ts, fn) {
  if (fn.name && ts.isIdentifier(fn.name)) return fn.name.text;
  if (
    fn.parent &&
    ts.isVariableDeclaration(fn.parent) &&
    ts.isIdentifier(fn.parent.name)
  )
    return fn.parent.name.text;
  if (
    fn.parent &&
    ts.isPropertyAssignment(fn.parent) &&
    ts.isIdentifier(fn.parent.name)
  )
    return fn.parent.name.text;
  return null;
}

function isExported(ts, fn) {
  const holder = ts.isFunctionDeclaration(fn)
    ? fn
    : fn.parent && ts.isVariableDeclaration(fn.parent)
      ? fn.parent.parent && fn.parent.parent.parent
      : null;
  return Boolean(
    holder &&
      holder.modifiers &&
      holder.modifiers.some((m) => m.kind === ts.SyntaxKind.ExportKeyword),
  );
}

function enclosingFunction(ts, node) {
  for (let at = node.parent; at; at = at.parent) {
    if (isFunctionLike(ts, at)) {
      return {
        node: at,
        name: functionNameOf(ts, at),
        exported: isExported(ts, at),
        params: at.parameters.map((p) =>
          ts.isIdentifier(p.name) ? p.name.text : null,
        ),
      };
    }
  }
  return null;
}

// Const declarations in a source file: identifier -> initializer node.
function declarationsOf(ts, source) {
  const found = new Map();
  const visit = (node) => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer &&
      node.parent &&
      ts.isVariableDeclarationList(node.parent) &&
      node.parent.flags & ts.NodeFlags.Const
    ) {
      found.set(node.name.text, node.initializer);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

// The loop `for (const x of LIST)` a variable comes from, if any.
function forOfListOf(ts, identifier) {
  for (let at = identifier.parent; at; at = at.parent) {
    if (
      ts.isForOfStatement(at) &&
      ts.isVariableDeclarationList(at.initializer) &&
      at.initializer.declarations.length === 1 &&
      ts.isIdentifier(at.initializer.declarations[0].name) &&
      at.initializer.declarations[0].name.text === identifier.text
    ) {
      return at.expression;
    }
    if (isFunctionLike(ts, at)) return null;
  }
  return null;
}

function unwrap(ts, node) {
  let at = node;
  while (
    at &&
    (ts.isParenthesizedExpression(at) ||
      ts.isNonNullExpression(at) ||
      ts.isAsExpression(at) ||
      ts.isSatisfiesExpression?.(at))
  )
    at = at.expression;
  return at;
}

function stringsOf(ts, node, context) {
  const at = unwrap(ts, node);
  if (!at) return null;
  if (ts.isStringLiteral(at) || ts.isNoSubstitutionTemplateLiteral(at))
    return [at.text];
  if (ts.isArrayLiteralExpression(at)) {
    const out = [];
    for (const element of at.elements) {
      const inner = stringsOf(ts, element, context);
      if (!inner) return null;
      out.push(...inner);
    }
    return out;
  }
  if (ts.isIdentifier(at)) {
    const local = context.declarations.get(at.text);
    if (local && local !== at) return stringsOf(ts, local, context);
    // Another file's constant: only by a constant's name (UPPER_SNAKE_CASE).
    if (/^[A-Z][A-Z0-9_]*$/.test(at.text) && context.constants.has(at.text))
      return [...context.constants.get(at.text)];
  }
  return null;
}

// A property of an object literal (or of a constant holding one).
function propertyOf(ts, node, property, context) {
  const at = unwrap(ts, node);
  if (!at) return null;
  if (ts.isObjectLiteralExpression(at)) {
    for (const p of at.properties) {
      if (
        ts.isPropertyAssignment(p) &&
        ts.isIdentifier(p.name) &&
        p.name.text === property
      )
        return stringsOf(ts, p.initializer, context);
    }
    return null;
  }
  if (ts.isIdentifier(at)) {
    const local = context.declarations.get(at.text);
    if (local) return propertyOf(ts, local, property, context);
  }
  return null;
}

/*
 * What an expression names:
 *   { kind: "literal", text }
 *   { kind: "param", index, property, prefix, suffix }   inside a function
 *   { kind: "unresolved", text }
 */
function patternsOf(ts, expression, fn, context) {
  const at = unwrap(ts, expression);
  if (!at) return [];
  if (ts.isIdentifier(at)) {
    // A parameter, then a loop variable, shadow a constant of the same name.
    if (fn && fn.params.indexOf(at.text) !== -1)
      return [
        {
          kind: "param",
          index: fn.params.indexOf(at.text),
          property: null,
          prefix: "",
          suffix: "",
        },
      ];
    const list = forOfListOf(ts, at);
    if (list) {
      const listed = stringsOf(ts, list, context);
      return listed
        ? listed.map((text) => ({ kind: "literal", text }))
        : [{ kind: "unresolved", text: at.text }];
    }
  }
  if (
    ts.isPropertyAccessExpression(at) &&
    ts.isIdentifier(at.expression) &&
    context.constants.enums &&
    context.constants.enums.has(`${at.expression.text}.${at.name.text}`)
  )
    return [
      {
        kind: "literal",
        text: context.constants.enums.get(
          `${at.expression.text}.${at.name.text}`,
        ),
      },
    ];
  if (
    ts.isPropertyAccessExpression(at) &&
    ts.isIdentifier(at.expression) &&
    !(fn && fn.params.indexOf(at.expression.text) !== -1)
  ) {
    // CONSTANT.property, of an object literal.
    const values = propertyOf(ts, at.expression, at.name.text, context);
    if (values) return values.map((text) => ({ kind: "literal", text }));
  }
  const strings = stringsOf(ts, at, context);
  if (strings && !ts.isArrayLiteralExpression(at))
    return strings.map((text) => ({ kind: "literal", text }));
  if (ts.isIdentifier(at)) return [{ kind: "unresolved", text: at.text }];
  if (
    ts.isPropertyAccessExpression(at) &&
    ts.isIdentifier(at.expression) &&
    fn &&
    fn.params.indexOf(at.expression.text) !== -1
  ) {
    return [
      {
        kind: "param",
        index: fn.params.indexOf(at.expression.text),
        property: at.name.text,
        prefix: "",
        suffix: "",
      },
    ];
  }
  if (
    ts.isCallExpression(at) &&
    ts.isPropertyAccessExpression(at.expression) &&
    ["toUpperCase", "toLowerCase", "trim"].indexOf(at.expression.name.text) !==
      -1
  )
    return patternsOf(ts, at.expression.expression, fn, context);
  if (ts.isTemplateExpression(at) && at.templateSpans.length === 1) {
    const span = at.templateSpans[0];
    return patternsOf(ts, span.expression, fn, context).map((pattern) => {
      if (pattern.kind === "literal")
        return {
          kind: "literal",
          text: `${at.head.text}${pattern.text}${span.literal.text}`,
        };
      if (pattern.kind === "param")
        return {
          ...pattern,
          prefix: `${at.head.text}${pattern.prefix}`,
          suffix: `${pattern.suffix}${span.literal.text}`,
        };
      return pattern;
    });
  }
  if (ts.isConditionalExpression(at))
    return patternsOf(ts, at.whenTrue, fn, context).concat(
      patternsOf(ts, at.whenFalse, fn, context),
    );
  return [{ kind: "unresolved", text: at.getText().slice(0, 60) }];
}

function calleeName(ts, call) {
  const callee = call.expression;
  if (ts.isIdentifier(callee)) return callee.text;
  if (ts.isPropertyAccessExpression(callee)) return callee.name.text;
  return null;
}

function serverEnvironmentReads(ts, files) {
  const texts = new Map(
    files.map((file) => [file, fs.readFileSync(file, "utf8")]),
  );
  const constants = new Map();
  for (const text of texts.values()) {
    let m;
    CONSTANT.lastIndex = 0;
    while ((m = CONSTANT.exec(text))) {
      if (!constants.has(m[1])) constants.set(m[1], new Set());
      constants.get(m[1]).add(m[3]);
    }
  }
  const enums = new Map();
  for (const text of texts.values()) {
    const enumRe = /\benum\s+([A-Za-z_$][\w$]*)\s*\{([^}]*)\}/g;
    let e;
    while ((e = enumRe.exec(text))) {
      const memberRe =
        /([A-Za-z_$][\w$]*)\s*=\s*["'`]([A-Za-z_][A-Za-z0-9_]*)["'`]/g;
      let m;
      while ((m = memberRe.exec(e[2]))) enums.set(`${e[1]}.${m[1]}`, m[2]);
    }
  }
  constants.enums = enums;
  const parsed = new Set();
  const parse = (file) => {
    parsed.add(file);
    return ts.createSourceFile(
      file,
      texts.get(file),
      ts.ScriptTarget.Latest,
      true,
      file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    );
  };
  const names = new Map();
  const unresolved = [];
  const add = (name, file) => {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) return;
    if (!names.has(name)) names.set(name, new Set());
    names.get(name).add(file);
  };
  // `${file}\n${name}` -> { file, name, exported, entries: [] }
  const readers = new Map();
  const addReader = (fn, file, entry) => {
    if (!fn || !fn.name) return false;
    const key = `${file}\n${fn.name}`;
    if (!readers.has(key))
      readers.set(key, {
        file,
        name: fn.name,
        exported: fn.exported,
        entries: [],
      });
    const reader = readers.get(key);
    if (
      reader.entries.some(
        (e) =>
          e.index === entry.index &&
          e.property === entry.property &&
          e.prefix === entry.prefix &&
          e.suffix === entry.suffix,
      )
    )
      return false;
    reader.entries.push(entry);
    return true;
  };
  const readersFor = (name, file) => {
    const local = readers.get(`${file}\n${name}`);
    if (local) return [local];
    return [...readers.values()].filter(
      (reader) => reader.name === name && reader.exported,
    );
  };

  for (const [file, text] of texts) {
    if (!/process\.env|\benv(Source)?\[|\.env\[|\benv\.[A-Z]/.test(text))
      continue;
    const source = parse(file);
    const context = { constants, declarations: declarationsOf(ts, source) };
    const visit = (node) => {
      if (
        ts.isPropertyAccessExpression(node) &&
        isEnvObject(ts, node.expression, context.declarations) &&
        /^[A-Z][A-Z0-9_]*$/.test(node.name.text)
      )
        add(node.name.text, file);
      if (
        ts.isElementAccessExpression(node) &&
        isEnvObject(ts, node.expression, context.declarations)
      ) {
        const fn = enclosingFunction(ts, node);
        for (const pattern of patternsOf(
          ts,
          node.argumentExpression,
          fn,
          context,
        )) {
          if (pattern.kind === "literal") add(pattern.text, file);
          else if (pattern.kind === "param") addReader(fn, file, pattern);
          else
            unresolved.push(
              `${path.relative(process.cwd(), file)}: process.env[${pattern.text}]`,
            );
        }
      }
      if (
        ts.isVariableDeclaration(node) &&
        node.initializer &&
        isProcessEnv(ts, node.initializer) &&
        ts.isObjectBindingPattern(node.name)
      ) {
        for (const element of node.name.elements) {
          const prop = element.propertyName || element.name;
          if (ts.isIdentifier(prop)) add(prop.text, file);
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }

  const visitedCalls = new Set();
  let changed = true;
  while (changed) {
    changed = false;
    const readerNames = [
      ...new Set([...readers.values()].map((reader) => reader.name)),
    ];
    if (readerNames.length === 0) break;
    const callRe = new RegExp(
      `\\b(${readerNames.map(escapeRegExp).join("|")})\\s*\\(`,
    );
    for (const [file, text] of texts) {
      if (!callRe.test(text)) continue;
      const source = parse(file);
      const context = { constants, declarations: declarationsOf(ts, source) };
      const visit = (node) => {
        if (ts.isCallExpression(node)) {
          const name = calleeName(ts, node);
          if (name && readerNames.indexOf(name) !== -1) {
            const fn = enclosingFunction(ts, node);
            for (const reader of readersFor(name, file)) {
              for (const entry of reader.entries.slice()) {
                const key = `${file}:${node.pos}:${reader.file}:${name}:${JSON.stringify(entry)}`;
                if (visitedCalls.has(key)) continue;
                visitedCalls.add(key);
                const argument = node.arguments[entry.index];
                if (!argument) continue;
                if (entry.property) {
                  const values = propertyOf(
                    ts,
                    argument,
                    entry.property,
                    context,
                  );
                  if (values)
                    for (const value of values)
                      add(`${entry.prefix}${value}${entry.suffix}`, file);
                  else if (
                    fn &&
                    unwrap(ts, argument) &&
                    ts.isIdentifier(unwrap(ts, argument)) &&
                    fn.params.indexOf(unwrap(ts, argument).text) !== -1
                  ) {
                    if (
                      addReader(fn, file, {
                        ...entry,
                        index: fn.params.indexOf(unwrap(ts, argument).text),
                      })
                    )
                      changed = true;
                  } else
                    unresolved.push(
                      `${path.relative(process.cwd(), file)}: ${name}(${argument.getText().slice(0, 60)}).${entry.property}`,
                    );
                  continue;
                }
                for (const pattern of patternsOf(ts, argument, fn, context)) {
                  if (pattern.kind === "literal")
                    add(`${entry.prefix}${pattern.text}${entry.suffix}`, file);
                  else if (pattern.kind === "param") {
                    if (
                      addReader(fn, file, {
                        index: pattern.index,
                        property: pattern.property,
                        prefix: `${entry.prefix}${pattern.prefix}`,
                        suffix: `${pattern.suffix}${entry.suffix}`,
                      })
                    )
                      changed = true;
                  } else
                    unresolved.push(
                      `${path.relative(process.cwd(), file)}: ${name}(${pattern.text})`,
                    );
                }
              }
            }
          }
        }
        ts.forEachChild(node, visit);
      };
      visit(source);
    }
  }
  return { names, readers, unresolved, parsedCount: parsed.size };
}

// The folders the app container's code is built from.
const SERVER_ROOTS = [
  "packages/App",
  "packages/Common/Server",
  "packages/Common/Types",
  "packages/Common/Utils",
  "ee/Server",
];

// The browser apps the app container serves: built for the browser, they read no setting of its environment.
const BROWSER_APPS =
  /FeatureSet[\\/](Dashboard|AdminDashboard|Accounts|StatusPage|PublicDashboard)$/;

// Every .ts and .tsx file of the server's code under `root`, tests and builds left out.
function serverSourceFiles(root) {
  const files = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (
        ["node_modules", "build", "Tests", "dist", "scripts"].includes(
          entry.name,
        )
      ) {
        continue;
      }

      const full = path.join(dir, entry.name);

      if (entry.isDirectory()) {
        if (!BROWSER_APPS.test(full)) {
          walk(full);
        }
      } else if (
        /\.tsx?$/.test(entry.name) &&
        !/\.test\.tsx?$/.test(entry.name) &&
        !/\.d\.ts$/.test(entry.name)
      ) {
        files.push(full);
      }
    }
  };

  for (const folder of SERVER_ROOTS) {
    walk(path.join(root, folder));
  }

  return files;
}

module.exports = { serverEnvironmentReads, serverSourceFiles };
