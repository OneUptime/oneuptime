"use strict";

/*
 * Every call of the server's shared parsers with the setting's name written
 * out, found with TypeScript's parser, for SettingRegistry.test.js (#12879):
 *
 *   parseBooleanEnvVar(name, default, { isExact })
 *   parseEnumEnvVar(name, values, default, { isExact })
 *   parseNumberEnvVar(name, default, { min, max, isMinExcluded, isInteger })
 *   parseIntEnvVar(name, default, { min, max })      min is 1 unless given
 *
 * (packages/Common/Server/Utils/EnvParse.ts and EnvironmentConfig.ts.) A
 * name, a default or a bound is read when it is a literal, or a constant of
 * the same file holding one; anything else is left out (undefined), so the
 * test compares what the call says and nothing it has to guess.
 *
 * A function of the same file that only hands its name and default on to a
 * parser is read through: parsePositiveIntegerFromEnv("A", 60) is
 * parseNumberEnvVar("A", 60, { min: 0, isMinExcluded: true, isInteger:
 * true }), as EnvironmentConfig.ts writes it (`via` names the function).
 *
 * A cache setting is handed to its parser as getCacheEnvVarName("DB"): the
 * name the cache's settings are read by, VALKEY_DB, or REDIS_DB, its older
 * name, while only that is set. It is read as VALKEY_DB, the list's.
 */

const fs = require("fs");
const path = require("path");

const PARSERS = {
  parseBooleanEnvVar: { type: "boolean", defaultAt: 1, optionsAt: 2 },
  parseEnumEnvVar: { type: "enum", valuesAt: 1, defaultAt: 2, optionsAt: 3 },
  parseNumberEnvVar: { type: "number", defaultAt: 1, optionsAt: 2 },
  parseIntEnvVar: { type: "integer", defaultAt: 1, optionsAt: 2 },
};

const CALL = new RegExp(`\\b(${Object.keys(PARSERS).join("|")})\\s*[<(]`);

function unwrap(ts, node) {
  let at = node;

  while (
    at &&
    (ts.isParenthesizedExpression(at) ||
      ts.isAsExpression(at) ||
      ts.isNonNullExpression(at) ||
      (ts.isSatisfiesExpression && ts.isSatisfiesExpression(at)))
  ) {
    at = at.expression;
  }

  return at;
}

// Const declarations of a file: name -> initializer.
function constantsOf(ts, source) {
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

/*
 * A literal's value: a string, a number (a negative one, and simple
 * arithmetic of literals such as 60 * 1000, included), true or false, or
 * an array of strings. undefined for anything else.
 */
function valueOf(ts, node, constants, depth) {
  const at = unwrap(ts, node);

  if (!at || (depth || 0) > 5) {
    return undefined;
  }

  if (ts.isStringLiteral(at) || ts.isNoSubstitutionTemplateLiteral(at)) {
    return at.text;
  }

  if (ts.isNumericLiteral(at)) {
    return Number(at.text.replace(/_/g, ""));
  }

  if (at.kind === ts.SyntaxKind.TrueKeyword) {
    return true;
  }

  if (at.kind === ts.SyntaxKind.FalseKeyword) {
    return false;
  }

  if (
    ts.isPrefixUnaryExpression(at) &&
    at.operator === ts.SyntaxKind.MinusToken
  ) {
    const inner = valueOf(ts, at.operand, constants, (depth || 0) + 1);

    return typeof inner === "number" ? -inner : undefined;
  }

  if (ts.isBinaryExpression(at)) {
    const left = valueOf(ts, at.left, constants, (depth || 0) + 1);
    const right = valueOf(ts, at.right, constants, (depth || 0) + 1);

    if (typeof left !== "number" || typeof right !== "number") {
      return undefined;
    }

    switch (at.operatorToken.kind) {
      case ts.SyntaxKind.AsteriskToken:
        return left * right;
      case ts.SyntaxKind.PlusToken:
        return left + right;
      case ts.SyntaxKind.MinusToken:
        return left - right;
      default:
        return undefined;
    }
  }

  if (ts.isArrayLiteralExpression(at)) {
    const values = at.elements.map((element) => {
      return valueOf(ts, element, constants, (depth || 0) + 1);
    });

    return values.every((value) => {
      return typeof value === "string";
    })
      ? values
      : undefined;
  }

  if (ts.isIdentifier(at) && constants.has(at.text)) {
    return valueOf(ts, constants.get(at.text), constants, (depth || 0) + 1);
  }

  return undefined;
}

// Each file's own constants, read once: a path -> its constants map.
const constantsByFile = new Map();

function fileConstantsOf(ts, file) {
  if (!constantsByFile.has(file)) {
    const source = ts.createSourceFile(
      file,
      fs.readFileSync(file, "utf8"),
      ts.ScriptTarget.Latest,
      true,
      file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    );

    constantsByFile.set(file, constantsOf(ts, source));
  }

  return constantsByFile.get(file);
}

// A literal node holding a value valueOf read: what an imported name stands for.
function literalOf(ts, value) {
  if (typeof value === "string") {
    return ts.factory.createStringLiteral(value);
  }

  if (typeof value === "boolean") {
    return value ? ts.factory.createTrue() : ts.factory.createFalse();
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    return value < 0
      ? ts.factory.createPrefixUnaryExpression(
          ts.SyntaxKind.MinusToken,
          ts.factory.createNumericLiteral(-value),
        )
      : ts.factory.createNumericLiteral(value);
  }

  return undefined;
}

/*
 * The constants a file imports by name from another file of the repository,
 * as literals of their values: a parser's bounds may be shared with the
 * Dashboard from Types (MIN_EXTERNAL_MCP_CONNECT_TIMEOUT_MS, with
 * EnvironmentConfig's parseIntEnvVar), and are read where they are written.
 */
function importedConstantsOf(ts, source, file) {
  const found = new Map();

  for (const statement of source.statements) {
    const clause = ts.isImportDeclaration(statement)
      ? statement.importClause
      : undefined;

    if (
      !clause ||
      clause.isTypeOnly ||
      !clause.namedBindings ||
      !ts.isNamedImports(clause.namedBindings) ||
      !ts.isStringLiteral(statement.moduleSpecifier) ||
      !statement.moduleSpecifier.text.startsWith(".")
    ) {
      continue;
    }

    const base = path.resolve(
      path.dirname(file),
      statement.moduleSpecifier.text,
    );
    const from = [
      `${base}.ts`,
      `${base}.tsx`,
      path.join(base, "index.ts"),
    ].find((candidate) => {
      return fs.existsSync(candidate);
    });

    if (!from) {
      continue;
    }

    const theirs = fileConstantsOf(ts, from);

    for (const element of clause.namedBindings.elements) {
      const name = (element.propertyName || element.name).text;
      const literal = theirs.has(name)
        ? literalOf(ts, valueOf(ts, theirs.get(name), theirs))
        : undefined;

      if (literal) {
        found.set(element.name.text, literal);
      }
    }
  }

  return found;
}

// The options object's literal properties: { min: 1, isExact: true }.
function optionsOf(ts, node, constants) {
  const at = unwrap(ts, node);
  const options = {};

  if (!at || !ts.isObjectLiteralExpression(at)) {
    return { options, isLiteral: !at };
  }

  for (const property of at.properties) {
    if (!ts.isPropertyAssignment(property) || !ts.isIdentifier(property.name)) {
      if (ts.isSpreadAssignment(property)) {
        return { options, isLiteral: false };
      }

      continue;
    }

    options[property.name.text] = valueOf(ts, property.initializer, constants);
  }

  return { options, isLiteral: true };
}

// The name a call is made to: parseNumberEnvVar, or EnvParse.parseNumberEnvVar.
function calleeNameOf(ts, node) {
  const callee = node.expression;

  if (ts.isIdentifier(callee)) {
    return callee.text;
  }

  return ts.isPropertyAccessExpression(callee) ? callee.name.text : null;
}

// The cache's name for a setting: "VALKEY_" and the suffix getCacheEnvVarName is given.
const CACHE_NAME_FUNCTION = "getCacheEnvVarName";
const CACHE_NAME_PREFIX = "VALKEY_";

// The argument getCacheEnvVarName(argument) is given, or null for anything else.
function cacheSuffixOf(ts, node) {
  const at = unwrap(ts, node);

  return at &&
    ts.isCallExpression(at) &&
    calleeNameOf(ts, at) === CACHE_NAME_FUNCTION &&
    at.arguments.length === 1
    ? at.arguments[0]
    : null;
}

// The setting a parser is handed: its name, a constant holding it, or getCacheEnvVarName("DB").
function settingNameOf(ts, node, constants) {
  const suffix = cacheSuffixOf(ts, node);

  if (suffix) {
    const text = valueOf(ts, suffix, constants);

    return typeof text === "string" ? `${CACHE_NAME_PREFIX}${text}` : undefined;
  }

  return valueOf(ts, node, constants);
}

// A function's parameters' names, in order; null for one that is not a plain name.
function parameterNamesOf(ts, fn) {
  const names = fn.parameters.map((parameter) => {
    return ts.isIdentifier(parameter.name) ? parameter.name.text : null;
  });

  return names.indexOf(null) === -1 ? names : null;
}

// The functions a file declares: [{ name, fn }], as function declarations or constants.
function functionsOf(ts, source) {
  const found = [];
  const visit = (node) => {
    if (ts.isFunctionDeclaration(node) && node.name && node.body) {
      found.push({ name: node.name.text, fn: node });
    }

    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer
    ) {
      const fn = unwrap(ts, node.initializer);

      if (fn && (ts.isArrowFunction(fn) || ts.isFunctionExpression(fn))) {
        found.push({ name: node.name.text, fn: fn });
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

/*
 * The functions of a file that hand the name they are given on to a parser,
 * or to another such function: name -> { parserName, nameAt, defaultAt,
 * defaultValue, options, isLiteral }, where nameAt is the parameter that
 * holds the name and defaultAt the one that holds the default (null when
 * the function gives the default itself, as defaultValue).
 */
function wrappersOf(ts, source, constants) {
  const wrappers = new Map();
  const functions = functionsOf(ts, source);
  let isGrowing = true;

  while (isGrowing) {
    isGrowing = false;

    for (const entry of functions) {
      if (wrappers.has(entry.name)) {
        continue;
      }

      const parameters = parameterNamesOf(ts, entry.fn);

      if (!parameters || parameters.length === 0) {
        continue;
      }

      const reads = [];
      const visit = (node) => {
        if (ts.isCallExpression(node) && node.arguments.length > 0) {
          const calleeName = calleeNameOf(ts, node);
          const suffix = cacheSuffixOf(ts, node.arguments[0]);
          const first = unwrap(ts, suffix || node.arguments[0]);

          if (
            calleeName &&
            (PARSERS[calleeName] || wrappers.has(calleeName)) &&
            first &&
            ts.isIdentifier(first) &&
            parameters.indexOf(first.text) !== -1
          ) {
            reads.push({
              node: node,
              calleeName: calleeName,
              name: first.text,
              namePrefix: suffix ? CACHE_NAME_PREFIX : "",
            });
          }
        }

        ts.forEachChild(node, visit);
      };

      visit(entry.fn.body);

      // One read of the setting it is given, or it is not one to read through.
      if (reads.length !== 1) {
        continue;
      }

      const read = reads[0];
      const parser = PARSERS[read.calleeName];
      const inner = parser ? null : wrappers.get(read.calleeName);
      const defaultArgument = unwrap(
        ts,
        read.node.arguments[parser ? parser.defaultAt : inner.defaultAt],
      );
      const isDefaultGiven =
        defaultArgument &&
        ts.isIdentifier(defaultArgument) &&
        parameters.indexOf(defaultArgument.text) !== -1;
      const options = parser
        ? optionsOf(ts, read.node.arguments[parser.optionsAt], constants)
        : { options: inner.options, isLiteral: inner.isLiteral };

      wrappers.set(entry.name, {
        parserName: parser ? read.calleeName : inner.parserName,
        nameAt: parameters.indexOf(read.name),
        // "VALKEY_" for a cache setting it is given the suffix of.
        namePrefix: read.namePrefix || (inner ? inner.namePrefix : ""),
        defaultAt: isDefaultGiven
          ? parameters.indexOf(defaultArgument.text)
          : null,
        defaultValue:
          isDefaultGiven || !defaultArgument
            ? undefined
            : valueOf(ts, defaultArgument, constants),
        options: options.options,
        isLiteral: options.isLiteral,
      });
      isGrowing = true;
    }
  }

  return wrappers;
}

/*
 * [{ file, line, parser, type, name, defaultValue, values, options, via }]
 * for each call whose name is a literal or a constant: `options` holds the
 * call's literal options, with `isLiteral` false when they could not all be
 * read (a spread, or a variable), and `via` the function of the file it was
 * read through, if any.
 */
function serverSettingParses(ts, files) {
  const calls = [];

  for (const file of files) {
    const text = fs.readFileSync(file, "utf8");

    if (!CALL.test(text)) {
      continue;
    }

    const source = ts.createSourceFile(
      file,
      text,
      ts.ScriptTarget.Latest,
      true,
      file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    );
    const constants = new Map([
      ...importedConstantsOf(ts, source, file),
      ...constantsOf(ts, source),
    ]);
    const wrappers = wrappersOf(ts, source, constants);
    const visit = (node) => {
      if (ts.isCallExpression(node)) {
        const calleeName = calleeNameOf(ts, node);
        const wrapper = calleeName ? wrappers.get(calleeName) : undefined;

        if (wrapper && node.arguments.length > wrapper.nameAt) {
          const name = valueOf(ts, node.arguments[wrapper.nameAt], constants);

          if (typeof name === "string" && /^[A-Z][A-Z0-9_]*$/.test(name)) {
            calls.push({
              file: file,
              line:
                source.getLineAndCharacterOfPosition(node.getStart()).line + 1,
              parser: wrapper.parserName,
              type: PARSERS[wrapper.parserName].type,
              name: `${wrapper.namePrefix}${name}`,
              defaultValue:
                wrapper.defaultAt === null
                  ? wrapper.defaultValue
                  : valueOf(ts, node.arguments[wrapper.defaultAt], constants),
              values: undefined,
              options: wrapper.options,
              isLiteral: wrapper.isLiteral,
              via: calleeName,
            });
          }
        }

        const parserName = calleeName;
        const parser = parserName ? PARSERS[parserName] : null;

        if (parser && node.arguments.length > 0) {
          const name = settingNameOf(ts, node.arguments[0], constants);

          if (typeof name === "string" && /^[A-Z][A-Z0-9_]*$/.test(name)) {
            const read = optionsOf(
              ts,
              node.arguments[parser.optionsAt],
              constants,
            );

            calls.push({
              file: file,
              line:
                source.getLineAndCharacterOfPosition(node.getStart()).line + 1,
              parser: parserName,
              type: parser.type,
              name: name,
              defaultValue: valueOf(
                ts,
                node.arguments[parser.defaultAt],
                constants,
              ),
              values:
                parser.valuesAt !== undefined
                  ? valueOf(ts, node.arguments[parser.valuesAt], constants)
                  : undefined,
              options: read.options,
              isLiteral: read.isLiteral,
              via: null,
            });
          }
        }
      }

      ts.forEachChild(node, visit);
    };

    visit(source);
  }

  return calls;
}

module.exports = { serverSettingParses, PARSERS };
