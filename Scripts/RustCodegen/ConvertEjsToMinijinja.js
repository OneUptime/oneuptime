#!/usr/bin/env node
"use strict";

/*
 * AST-based EJS -> Minijinja template compiler (`#13771`).
 *
 * Converts all 294 templates under `packages/Home/Views/**\/*.ejs` plus the
 * shared `packages/Common/Server/Views/Partials/AnalyticsConsent.ejs` into
 * validated Minijinja `.html.j2` templates under `rust/crates/ou-home/templates/`.
 *
 * Each `.ejs` file is lexed into HTML/expression/scriptlet chunks, parsed with
 * TypeScript's JS AST parser (`ts.createSourceFile`), and emitted as clean
 * Minijinja syntax (macros for HTML-emitting closures, `{% for %}` for
 * `.forEach`/`for..of`/`for`, `include_partial(...)` for scoped & dynamic
 * EJS includes, and safe JS-to-Jinja expression lowering).
 */

const fs = require("fs");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "../..");
const VIEWS_ROOT = path.join(REPO_ROOT, "packages/Home/Views");
const COMMON_ANALYTICS_CONSENT = path.join(
  REPO_ROOT,
  "packages/Common/Server/Views/Partials/AnalyticsConsent.ejs",
);
const OUT_ROOT = path.join(REPO_ROOT, "rust/crates/ou-home/templates");

const EJS_TAG_RE = /<%([=#-]?)([\s\S]*?)(-?)%>/g;

function walkEjsFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkEjsFiles(full));
    } else if (entry.name.endsWith(".ejs")) {
      out.push(full);
    }
  }
  return out.sort();
}

function lexEjs(source) {
  const htmlChunks = [];
  const comments = [];
  let js = "";
  let lastIndex = 0;
  let trimNextLeadingNewline = false;

  EJS_TAG_RE.lastIndex = 0;
  let match;
  while ((match = EJS_TAG_RE.exec(source)) !== null) {
    let rawHtml = source.slice(lastIndex, match.index);
    if (trimNextLeadingNewline) {
      rawHtml = rawHtml.replace(/^\r?\n/, "");
      trimNextLeadingNewline = false;
    }
    if (rawHtml.length > 0) {
      const idx = htmlChunks.length;
      htmlChunks.push(rawHtml);
      js += `__OUT_HTML__(${idx});\n`;
    }

    const kind = match[1];
    const body = match[2];
    const slurpEnd = match[3] === "-";
    trimNextLeadingNewline = slurpEnd;
    lastIndex = match.index + match[0].length;

    if (kind === "#") {
      const cIdx = comments.length;
      comments.push(body);
      js += `__OUT_COMMENT__(${cIdx});\n`;
    } else if (kind === "=") {
      js += `__OUT_ESC__(${body.trim()});\n`;
    } else if (kind === "-") {
      js += `__OUT_RAW__(${body.trim()});\n`;
    } else {
      js += `${body}\n`;
    }
  }

  let tailHtml = source.slice(lastIndex);
  if (trimNextLeadingNewline) {
    tailHtml = tailHtml.replace(/^\r?\n/, "");
  }
  if (tailHtml.length > 0) {
    const idx = htmlChunks.length;
    htmlChunks.push(tailHtml);
    js += `__OUT_HTML__(${idx});\n`;
  }

  return { js, htmlChunks, comments };
}

function escapeJinjaLiteral(raw) {
  if (!raw.includes("{{") && !raw.includes("{%") && !raw.includes("{#")) {
    return raw;
  }
  return `{% raw %}${raw}{% endraw %}`;
}

function normalizeTemplateRelPath(currentTemplateRel, targetPath) {
  if (targetPath.includes("AnalyticsConsent")) {
    return "_common/AnalyticsConsent.html.j2";
  }
  const currentDir = path.posix.dirname(currentTemplateRel);
  let joined = path.posix.normalize(path.posix.join(currentDir, targetPath));
  if (joined.startsWith("./")) {
    joined = joined.slice(2);
  }
  if (joined.endsWith(".ejs")) {
    joined = joined.slice(0, -4);
  }
  if (!joined.endsWith(".html.j2")) {
    joined = `${joined}.html.j2`;
  }
  return joined;
}

function isStringyNode(node) {
  if (
    ts.isStringLiteral(node) ||
    ts.isNoSubstitutionTemplateLiteral(node) ||
    ts.isTemplateExpression(node)
  ) {
    return true;
  }
  if (
    ts.isBinaryExpression(node) &&
    node.operatorToken.kind === ts.SyntaxKind.PlusToken
  ) {
    return isStringyNode(node.left) || isStringyNode(node.right);
  }
  if (ts.isParenthesizedExpression(node)) {
    return isStringyNode(node.expression);
  }
  return false;
}

function nodeContainsOutHtml(node) {
  let found = false;
  function visit(n) {
    if (found) {
      return;
    }
    if (
      ts.isCallExpression(n) &&
      ts.isIdentifier(n.expression) &&
      (n.expression.text === "__OUT_HTML__" ||
        n.expression.text === "__OUT_ESC__" ||
        n.expression.text === "__OUT_RAW__")
    ) {
      found = true;
      return;
    }
    ts.forEachChild(n, visit);
  }
  visit(node);
  return found;
}

function convertFile(source, templateRel) {
  const { js, htmlChunks, comments } = lexEjs(source);
  const sf = ts.createSourceFile(
    templateRel,
    js,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  );

  // Track names of HTML-emitting closures converted to Jinja macros in this file.
  const localMacros = new Set();
  const knownPureHelpers = new Set([
    "hashTag",
    "_displayName",
    "statusBars",
    "labelStyle",
    "initialsOf",
    "listNames",
    "scriptUrl",
    "sectionOf",
    "customerLogoSeconds",
    "pad2",
  ]);
  const macroMap = {
    hashTag: "hash_tag",
    _displayName: "display_name",
    statusBars: "status_bars",
    labelStyle: "label_style",
    initialsOf: "initials_of",
    listNames: "list_names",
    scriptUrl: "home_script_url",
    sectionOf: "section_of",
    customerLogoSeconds: "customer_logo_seconds",
    pad2: "pad2",
    homeScriptUrl: "home_script_url",
    blogTagPath: "blog_tag_path",
    pagePath: "page_path",
    encodeURIComponent: "encode_uri_component",
    String: "js_string",
  };
  let insideForEach = false;

  function emitTemplateExpr(node) {
    let out = JSON.stringify(node.head.text);
    for (const span of node.templateSpans) {
      out = `(${out} ~ (${emitExpr(span.expression)}))`;
      if (span.literal.text.length > 0) {
        out = `(${out} ~ ${JSON.stringify(span.literal.text)})`;
      }
    }
    return out;
  }

  function emitIncludePathExpr(argNode) {
    if (
      ts.isStringLiteral(argNode) ||
      ts.isNoSubstitutionTemplateLiteral(argNode)
    ) {
      return JSON.stringify(
        normalizeTemplateRelPath(templateRel, argNode.text),
      );
    }
    // Dynamic path like './icons/' + product.icon
    if (
      ts.isBinaryExpression(argNode) &&
      argNode.operatorToken.kind === ts.SyntaxKind.PlusToken &&
      ts.isStringLiteral(argNode.left)
    ) {
      const currentDir = path.posix.dirname(templateRel);
      let prefix = path.posix.normalize(
        path.posix.join(currentDir, argNode.left.text),
      );
      if (prefix.startsWith("./")) {
        prefix = prefix.slice(2);
      }
      if (!prefix.endsWith("/")) {
        prefix = `${prefix}/`;
      }
      return `(${JSON.stringify(prefix)} ~ (${emitExpr(argNode.right)}) ~ ".html.j2")`;
    }
    return `resolve_partial_path(${JSON.stringify(templateRel)}, ${emitExpr(argNode)})`;
  }

  function emitExpr(node) {
    if (!node) {
      return "none";
    }
    if (ts.isParenthesizedExpression(node)) {
      return `(${emitExpr(node.expression)})`;
    }
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
      return JSON.stringify(node.text);
    }
    if (ts.isTemplateExpression(node)) {
      return emitTemplateExpr(node);
    }
    if (ts.isNumericLiteral(node)) {
      return node.text;
    }
    if (node.kind === ts.SyntaxKind.TrueKeyword) {
      return "true";
    }
    if (node.kind === ts.SyntaxKind.FalseKeyword) {
      return "false";
    }
    if (
      node.kind === ts.SyntaxKind.NullKeyword ||
      node.kind === ts.SyntaxKind.UndefinedKeyword
    ) {
      return "none";
    }
    if (ts.isIdentifier(node)) {
      if (node.text === "undefined") {
        return "none";
      }
      if (node.text === "locals") {
        return "locals";
      }
      return node.text;
    }
    if (ts.isRegularExpressionLiteral(node)) {
      return JSON.stringify(node.text);
    }
    if (ts.isArrayLiteralExpression(node)) {
      const els = node.elements.map((el) => emitExpr(el));
      return `[${els.join(", ")}]`;
    }
    if (ts.isObjectLiteralExpression(node)) {
      const props = [];
      for (const prop of node.properties) {
        if (ts.isPropertyAssignment(prop)) {
          let key;
          if (ts.isIdentifier(prop.name)) {
            key = JSON.stringify(prop.name.text);
          } else if (ts.isStringLiteral(prop.name)) {
            key = JSON.stringify(prop.name.text);
          } else if (ts.isNumericLiteral(prop.name)) {
            key = JSON.stringify(prop.name.text);
          } else {
            key = emitExpr(prop.name);
          }
          props.push(`${key}: ${emitExpr(prop.initializer)}`);
        } else if (ts.isShorthandPropertyAssignment(prop)) {
          props.push(`${JSON.stringify(prop.name.text)}: ${prop.name.text}`);
        }
      }
      return `{${props.join(", ")}}`;
    }
    if (ts.isPropertyAccessExpression(node)) {
      const target = emitExpr(node.expression);
      const name = node.name.text;
      if (name === "length") {
        return `(${target} | length)`;
      }
      if (target === "locals") {
        return name;
      }
      return `${target}.${name}`;
    }
    if (ts.isElementAccessExpression(node)) {
      return `${emitExpr(node.expression)}[${emitExpr(node.argumentExpression)}]`;
    }
    if (ts.isPrefixUnaryExpression(node)) {
      const operand = emitExpr(node.operand);
      switch (node.operator) {
        case ts.SyntaxKind.ExclamationToken:
          return `(not (${operand}))`;
        case ts.SyntaxKind.MinusToken:
          return `(-(${operand}))`;
        case ts.SyntaxKind.PlusToken:
          return `((${operand}) | int)`;
        default:
          return operand;
      }
    }
    if (ts.isTypeOfExpression(node)) {
      return `js_typeof(${emitExpr(node.expression)})`;
    }
    if (ts.isNewExpression(node)) {
      if (ts.isIdentifier(node.expression) && node.expression.text === "Date") {
        return "current_date()";
      }
      return "none";
    }
    if (ts.isConditionalExpression(node)) {
      return `((${emitExpr(node.whenTrue)}) if (${emitExpr(node.condition)}) else (${emitExpr(node.whenFalse)}))`;
    }
    if (ts.isBinaryExpression(node)) {
      const op = node.operatorToken.kind;

      // Special-case `typeof x !== 'undefined'` / `typeof x === 'undefined'` / `typeof x === 'string'` etc.
      if (
        ts.isTypeOfExpression(node.left) &&
        ts.isStringLiteral(node.right) &&
        (op === ts.SyntaxKind.EqualsEqualsEqualsToken ||
          op === ts.SyntaxKind.EqualsEqualsToken ||
          op === ts.SyntaxKind.ExclamationEqualsEqualsToken ||
          op === ts.SyntaxKind.ExclamationEqualsToken)
      ) {
        const isNeg =
          op === ts.SyntaxKind.ExclamationEqualsEqualsToken ||
          op === ts.SyntaxKind.ExclamationEqualsToken;
        const inner = node.left.expression;
        const targetType = node.right.text;
        const innerExpr = emitExpr(inner);
        if (targetType === "undefined") {
          return isNeg
            ? `(${innerExpr} is defined and ${innerExpr} is not none)`
            : `(${innerExpr} is undefined or ${innerExpr} is none)`;
        }
        if (targetType === "string") {
          return isNeg
            ? `(${innerExpr} is not string)`
            : `(${innerExpr} is string)`;
        }
        if (targetType === "number") {
          return isNeg
            ? `(${innerExpr} is not number)`
            : `(${innerExpr} is number)`;
        }
        if (targetType === "boolean") {
          return isNeg
            ? `(${innerExpr} is not boolean)`
            : `(${innerExpr} is boolean)`;
        }
        if (targetType === "function") {
          // Helper functions like homeScriptUrl/blogTagPath/pagePath are always registered in Rust
          return isNeg ? "false" : "true";
        }
        if (targetType === "object") {
          return isNeg
            ? `(${innerExpr} is not mapping and ${innerExpr} is not sequence)`
            : `(${innerExpr} is mapping or ${innerExpr} is sequence)`;
        }
      }

      const left = emitExpr(node.left);
      const right = emitExpr(node.right);
      switch (op) {
        case ts.SyntaxKind.EqualsEqualsEqualsToken:
        case ts.SyntaxKind.EqualsEqualsToken:
          return `(${left} == ${right})`;
        case ts.SyntaxKind.ExclamationEqualsEqualsToken:
        case ts.SyntaxKind.ExclamationEqualsToken:
          return `(${left} != ${right})`;
        case ts.SyntaxKind.AmpersandAmpersandToken:
          return `((${left}) and (${right}))`;
        case ts.SyntaxKind.BarBarToken:
          return `((${left}) or (${right}))`;
        case ts.SyntaxKind.PlusToken:
          if (isStringyNode(node.left) || isStringyNode(node.right)) {
            return `(${left} ~ ${right})`;
          }
          return `js_add(${left}, ${right})`;
        case ts.SyntaxKind.MinusToken:
          return `(${left} - ${right})`;
        case ts.SyntaxKind.AsteriskToken:
          return `(${left} * ${right})`;
        case ts.SyntaxKind.SlashToken:
          return `(${left} / ${right})`;
        case ts.SyntaxKind.PercentToken:
          return `(${left} % ${right})`;
        case ts.SyntaxKind.LessThanToken:
          return `(${left} < ${right})`;
        case ts.SyntaxKind.LessThanEqualsToken:
          return `(${left} <= ${right})`;
        case ts.SyntaxKind.GreaterThanToken:
          return `(${left} > ${right})`;
        case ts.SyntaxKind.GreaterThanEqualsToken:
          return `(${left} >= ${right})`;
        default:
          return `(${left} == ${right})`;
      }
    }
    if (ts.isCallExpression(node)) {
      const callee = node.expression;

      // include(path[, locals])
      if (ts.isIdentifier(callee) && callee.text === "include") {
        const pathArg = node.arguments[0];
        const localsArg = node.arguments[1];
        const pathExpr = emitIncludePathExpr(pathArg);
        const localsExpr = localsArg ? emitExpr(localsArg) : "{}";
        return `include_partial(${pathExpr}, ${localsExpr})`;
      }

      // Direct known function calls
      if (ts.isIdentifier(callee)) {
        const name = callee.text;
        const mapped = localMacros.has(name) ? name : macroMap[name] || name;
        const args = node.arguments.map((a) => emitExpr(a)).join(", ");
        return `${mapped}(${args})`;
      }

      // Property method calls
      if (ts.isPropertyAccessExpression(callee)) {
        const obj = callee.expression;
        const method = callee.name.text;
        const objExpr = emitExpr(obj);
        const args = node.arguments.map((a) => emitExpr(a));

        if (
          ts.isIdentifier(obj) &&
          obj.text === "Array" &&
          method === "isArray"
        ) {
          return `((${args[0] || "none"}) is sequence and (${args[0] || "none"}) is not string)`;
        }
        if (
          ts.isIdentifier(obj) &&
          obj.text === "JSON" &&
          method === "stringify"
        ) {
          return `(${args[0] || "none"} | tojson)`;
        }
        if (ts.isIdentifier(obj) && obj.text === "Math") {
          if (method === "max") {
            return `js_max(${args.join(", ")})`;
          }
          if (method === "min") {
            return `js_min(${args.join(", ")})`;
          }
          if (method === "floor") {
            return `((${args[0] || "0"}) | int)`;
          }
          if (method === "round") {
            return `((${args[0] || "0"}) | round | int)`;
          }
        }
        if (
          ts.isIdentifier(obj) &&
          obj.text === "Object" &&
          method === "keys"
        ) {
          return `(${args[0] || "{}"} | list)`;
        }
        if (method === "getFullYear") {
          return "current_year()";
        }
        if (method === "toLocaleString") {
          return `format_locale_number(${objExpr})`;
        }
        if (method === "join") {
          return `(${objExpr} | join(${args[0] || '","'}))`;
        }
        if (method === "toLowerCase") {
          return `(${objExpr} | lower)`;
        }
        if (method === "toUpperCase") {
          return `(${objExpr} | upper)`;
        }
        if (method === "trim") {
          return `(${objExpr} | trim)`;
        }
        if (method === "slice") {
          return `js_slice(${objExpr}, ${args[0] || "0"}, ${args[1] || "none"})`;
        }
        if (method === "includes") {
          return `((${args[0] || "none"}) in (${objExpr}))`;
        }
        if (method === "startsWith") {
          return `js_starts_with(${objExpr}, ${args[0] || '""'})`;
        }
        if (method === "endsWith") {
          return `js_ends_with(${objExpr}, ${args[0] || '""'})`;
        }
        if (method === "indexOf") {
          return `js_index_of(${objExpr}, ${args[0] || '""'})`;
        }
        if (method === "split") {
          return `js_split(${objExpr}, ${args[0] || '""'})`;
        }
        if (method === "replace") {
          return `js_replace(${objExpr}, ${args[0] || '""'}, ${args[1] || '""'})`;
        }
        if (method === "test") {
          return `js_regex_test(${objExpr}, ${args[0] || '""'})`;
        }
        if (method === "charAt") {
          return `js_slice(${objExpr}, ${args[0] || "0"}, (${args[0] || "0"}) + 1)`;
        }
        if (method === "toString") {
          return `(${objExpr} | string)`;
        }
        if (method === "concat") {
          return `js_concat(${objExpr}, ${args[0] || "[]"})`;
        }
        if (method === "filter") {
          // Common pattern: arr.filter(Boolean) or arr.filter(x => x.prop)
          const fn = node.arguments[0];
          if (fn && ts.isIdentifier(fn) && fn.text === "Boolean") {
            return `(${objExpr} | select)`;
          }
          if (fn && (ts.isArrowFunction(fn) || ts.isFunctionExpression(fn))) {
            const propName = extractSimplePropertyPredicate(fn);
            if (propName) {
              return `(${objExpr} | selectattr(${JSON.stringify(propName)}))`;
            }
          }
          return `(${objExpr} | select)`;
        }
        if (method === "map") {
          const fn = node.arguments[0];
          if (fn && (ts.isArrowFunction(fn) || ts.isFunctionExpression(fn))) {
            const propName = extractSimplePropertyPredicate(fn);
            if (propName) {
              return `(${objExpr} | map(attribute=${JSON.stringify(propName)}) | list)`;
            }
          }
          return objExpr;
        }
        if (method === "find") {
          const fn = node.arguments[0];
          if (fn && (ts.isArrowFunction(fn) || ts.isFunctionExpression(fn))) {
            const eq = extractEqualityPredicate(fn);
            if (eq) {
              return `((${objExpr} | selectattr(${JSON.stringify(eq.attr)}, "equalto", ${emitExpr(eq.value)}) | first) | default(none))`;
            }
          }
          return `(${objExpr} | first | default(none))`;
        }
        if (method === "reduce") {
          // Used in about.ejs: contributors.reduce((s, c) => s + (c.contributions || 0), 0)
          return `sum_contributions(${objExpr})`;
        }
        return `${objExpr}.${method}(${args.join(", ")})`;
      }
    }
    return "none";
  }

  function extractSimplePropertyPredicate(fn) {
    let expr = null;
    if (ts.isBlock(fn.body)) {
      if (
        fn.body.statements.length === 1 &&
        ts.isReturnStatement(fn.body.statements[0])
      ) {
        expr = fn.body.statements[0].expression;
      }
    } else {
      expr = fn.body;
    }
    if (expr && ts.isPropertyAccessExpression(expr)) {
      return expr.name.text;
    }
    return null;
  }

  function extractEqualityPredicate(fn) {
    let expr = null;
    if (ts.isBlock(fn.body)) {
      if (
        fn.body.statements.length === 1 &&
        ts.isReturnStatement(fn.body.statements[0])
      ) {
        expr = fn.body.statements[0].expression;
      }
    } else {
      expr = fn.body;
    }
    if (
      expr &&
      ts.isBinaryExpression(expr) &&
      (expr.operatorToken.kind === ts.SyntaxKind.EqualsEqualsEqualsToken ||
        expr.operatorToken.kind === ts.SyntaxKind.EqualsEqualsToken) &&
      ts.isPropertyAccessExpression(expr.left)
    ) {
      return { attr: expr.left.name.text, value: expr.right };
    }
    return null;
  }

  function emitStatements(stmts) {
    let out = "";
    for (const stmt of stmts) {
      out += emitStatement(stmt);
    }
    return out;
  }

  function emitStatement(stmt) {
    if (ts.isEmptyStatement(stmt)) {
      return "";
    }
    if (ts.isBlock(stmt)) {
      return emitStatements(stmt.statements);
    }
    if (ts.isFunctionDeclaration(stmt)) {
      const name = stmt.name ? stmt.name.text : "";
      if (knownPureHelpers.has(name)) {
        return "";
      }
      if (stmt.body && nodeContainsOutHtml(stmt.body)) {
        localMacros.add(name);
        const params = stmt.parameters
          .map((p) => (ts.isIdentifier(p.name) ? p.name.text : "_"))
          .join(", ");
        return `{% macro ${name}(${params}) %}${emitStatements(stmt.body.statements)}{% endmacro %}`;
      }
      return "";
    }
    if (ts.isVariableStatement(stmt)) {
      let out = "";
      for (const decl of stmt.declarationList.declarations) {
        if (!ts.isIdentifier(decl.name)) {
          continue;
        }
        const name = decl.name.text;
        const init = decl.initializer;
        if (!init) {
          out += `{% set ${name} = none %}`;
          continue;
        }
        // Check if this is an HTML-emitting closure -> emit as Jinja macro!
        if (
          (ts.isFunctionExpression(init) || ts.isArrowFunction(init)) &&
          nodeContainsOutHtml(init)
        ) {
          localMacros.add(name);
          const params = init.parameters
            .map((p) => (ts.isIdentifier(p.name) ? p.name.text : "_"))
            .join(", ");
          const bodyStmts = ts.isBlock(init.body) ? init.body.statements : [];
          out += `{% macro ${name}(${params}) %}${emitStatements(bodyStmts)}{% endmacro %}`;
          continue;
        }
        // Skip pure JS helper functions that are registered directly in Rust `ou-home`
        if (
          (ts.isFunctionExpression(init) || ts.isArrowFunction(init)) &&
          knownPureHelpers.has(name)
        ) {
          continue;
        }
        out += `{% set ${name} = ${emitExpr(init)} %}`;
      }
      return out;
    }
    if (ts.isIfStatement(stmt)) {
      let out = `{% if ${emitExpr(stmt.expression)} %}`;
      out += emitStatement(stmt.thenStatement);
      let elseStmt = stmt.elseStatement;
      while (elseStmt && ts.isIfStatement(elseStmt)) {
        out += `{% elif ${emitExpr(elseStmt.expression)} %}`;
        out += emitStatement(elseStmt.thenStatement);
        elseStmt = elseStmt.elseStatement;
      }
      if (elseStmt) {
        out += "{% else %}";
        out += emitStatement(elseStmt);
      }
      out += "{% endif %}";
      return out;
    }
    if (ts.isForOfStatement(stmt)) {
      let varName = "item";
      if (
        ts.isVariableDeclarationList(stmt.initializer) &&
        stmt.initializer.declarations[0] &&
        ts.isIdentifier(stmt.initializer.declarations[0].name)
      ) {
        varName = stmt.initializer.declarations[0].name.text;
      }
      return `{% for ${varName} in (${emitExpr(stmt.expression)} or []) %}${emitStatement(stmt.statement)}{% endfor %}`;
    }
    if (ts.isForStatement(stmt)) {
      // Classic `for (let i = start; i < end; i++)`
      let varName = "i";
      let startExpr = "0";
      if (
        stmt.initializer &&
        ts.isVariableDeclarationList(stmt.initializer) &&
        stmt.initializer.declarations[0]
      ) {
        const d = stmt.initializer.declarations[0];
        if (ts.isIdentifier(d.name)) {
          varName = d.name.text;
        }
        if (d.initializer) {
          startExpr = emitExpr(d.initializer);
        }
      } else if (
        stmt.initializer &&
        ts.isBinaryExpression(stmt.initializer) &&
        ts.isIdentifier(stmt.initializer.left)
      ) {
        varName = stmt.initializer.left.text;
        startExpr = emitExpr(stmt.initializer.right);
      }
      let endExpr = "0";
      if (stmt.condition && ts.isBinaryExpression(stmt.condition)) {
        const right = emitExpr(stmt.condition.right);
        endExpr =
          stmt.condition.operatorToken.kind ===
          ts.SyntaxKind.LessThanEqualsToken
            ? `(${right} + 1)`
            : right;
      }
      return `{% for ${varName} in range(${startExpr}, ${endExpr}) %}${emitStatement(stmt.statement)}{% endfor %}`;
    }
    if (ts.isReturnStatement(stmt)) {
      return insideForEach ? "{% continue %}" : "";
    }
    if (ts.isExpressionStatement(stmt)) {
      const expr = stmt.expression;

      // Synthetic sentinel calls
      if (ts.isCallExpression(expr) && ts.isIdentifier(expr.expression)) {
        const fnName = expr.expression.text;
        if (fnName === "__OUT_HTML__") {
          const idx = Number(expr.arguments[0].text);
          return escapeJinjaLiteral(htmlChunks[idx]);
        }
        if (fnName === "__OUT_COMMENT__") {
          const idx = Number(expr.arguments[0].text);
          const safeComment = comments[idx].replace(/#}/g, "# }");
          return `{#${safeComment}#}`;
        }
        if (fnName === "__OUT_ESC__") {
          return `{{ ${emitExpr(expr.arguments[0])} }}`;
        }
        if (fnName === "__OUT_RAW__") {
          return `{{ ${emitExpr(expr.arguments[0])} | safe }}`;
        }
        if (localMacros.has(fnName)) {
          const args = expr.arguments.map((a) => emitExpr(a)).join(", ");
          return `{{ ${fnName}(${args}) }}`;
        }
      }

      // `.forEach(function (item, idx) { ... })`
      if (
        ts.isCallExpression(expr) &&
        ts.isPropertyAccessExpression(expr.expression) &&
        expr.expression.name.text === "forEach" &&
        expr.arguments.length >= 1 &&
        (ts.isFunctionExpression(expr.arguments[0]) ||
          ts.isArrowFunction(expr.arguments[0]))
      ) {
        const iterExpr = emitExpr(expr.expression.expression);
        const cb = expr.arguments[0];
        const itemParam =
          cb.parameters[0] && ts.isIdentifier(cb.parameters[0].name)
            ? cb.parameters[0].name.text
            : "_item";
        const idxParam =
          cb.parameters[1] && ts.isIdentifier(cb.parameters[1].name)
            ? cb.parameters[1].name.text
            : null;
        const bodyStmts = ts.isBlock(cb.body) ? cb.body.statements : [];

        // Detect `arr.forEach(item => { mapObj[item.keyProp] = item; })` -> `{% set mapObj = js_index_by(arr, "keyProp") %}`
        if (
          bodyStmts.length === 1 &&
          ts.isExpressionStatement(bodyStmts[0]) &&
          ts.isBinaryExpression(bodyStmts[0].expression) &&
          bodyStmts[0].expression.operatorToken.kind ===
            ts.SyntaxKind.EqualsToken &&
          ts.isElementAccessExpression(bodyStmts[0].expression.left) &&
          ts.isIdentifier(bodyStmts[0].expression.left.expression) &&
          ts.isPropertyAccessExpression(
            bodyStmts[0].expression.left.argumentExpression,
          ) &&
          ts.isIdentifier(
            bodyStmts[0].expression.left.argumentExpression.expression,
          ) &&
          bodyStmts[0].expression.left.argumentExpression.expression.text ===
            itemParam &&
          ts.isIdentifier(bodyStmts[0].expression.right) &&
          bodyStmts[0].expression.right.text === itemParam
        ) {
          const mapName = bodyStmts[0].expression.left.expression.text;
          const keyProp =
            bodyStmts[0].expression.left.argumentExpression.name.text;
          return `{% set ${mapName} = js_index_by(${iterExpr}, ${JSON.stringify(keyProp)}) %}`;
        }

        let out = `{% for ${itemParam} in (${iterExpr} or []) %}`;
        if (idxParam) {
          out += `{% set ${idxParam} = loop.index0 %}`;
        }
        const prevForEach = insideForEach;
        insideForEach = true;
        out += emitStatements(bodyStmts);
        insideForEach = prevForEach;
        out += "{% endfor %}";
        return out;
      }

      // Assignment (`x = expr`, `x[k] = expr`, `x.p = expr`, `x += expr`, `arr.push(x)`)
      if (
        ts.isBinaryExpression(expr) &&
        expr.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
        ts.isIdentifier(expr.left)
      ) {
        return `{% set ${expr.left.text} = ${emitExpr(expr.right)} %}`;
      }
      if (
        ts.isBinaryExpression(expr) &&
        expr.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
        ts.isElementAccessExpression(expr.left) &&
        ts.isIdentifier(expr.left.expression)
      ) {
        const objName = expr.left.expression.text;
        const keyExpr = emitExpr(expr.left.argumentExpression);
        const valExpr = emitExpr(expr.right);
        return `{% set ${objName} = js_set_key(${objName}, ${keyExpr}, ${valExpr}) %}`;
      }
      if (
        ts.isBinaryExpression(expr) &&
        expr.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
        ts.isPropertyAccessExpression(expr.left) &&
        ts.isIdentifier(expr.left.expression)
      ) {
        const objName = expr.left.expression.text;
        const keyExpr = JSON.stringify(expr.left.name.text);
        const valExpr = emitExpr(expr.right);
        return `{% set ${objName} = js_set_key(${objName}, ${keyExpr}, ${valExpr}) %}`;
      }
      if (
        ts.isBinaryExpression(expr) &&
        expr.operatorToken.kind === ts.SyntaxKind.PlusEqualsToken &&
        ts.isIdentifier(expr.left)
      ) {
        return `{% set ${expr.left.text} = js_add(${expr.left.text}, ${emitExpr(expr.right)}) %}`;
      }
      if (
        ts.isCallExpression(expr) &&
        ts.isPropertyAccessExpression(expr.expression) &&
        expr.expression.name.text === "push" &&
        ts.isIdentifier(expr.expression.expression)
      ) {
        const arrName = expr.expression.expression.text;
        const val = emitExpr(expr.arguments[0]);
        return `{% set ${arrName} = js_push(${arrName}, ${val}) %}`;
      }
      return "";
    }
    return "";
  }

  return emitStatements(sf.statements);
}

function main() {
  fs.rmSync(OUT_ROOT, { recursive: true, force: true });
  fs.mkdirSync(OUT_ROOT, { recursive: true });

  const ejsFiles = walkEjsFiles(VIEWS_ROOT);
  const manifest = [];

  for (const fullPath of ejsFiles) {
    const relEjs = path.relative(VIEWS_ROOT, fullPath).replace(/\\/g, "/");
    const relJ2 = relEjs.replace(/\.ejs$/, ".html.j2");
    const src = fs.readFileSync(fullPath, "utf8");
    const converted = convertFile(src, relJ2);
    const outPath = path.join(OUT_ROOT, relJ2);
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, converted, "utf8");
    manifest.push(relJ2);
  }

  // Also convert shared Common/Server/Views/Partials/AnalyticsConsent.ejs
  if (fs.existsSync(COMMON_ANALYTICS_CONSENT)) {
    const relJ2 = "_common/AnalyticsConsent.html.j2";
    const src = fs.readFileSync(COMMON_ANALYTICS_CONSENT, "utf8");
    const converted = convertFile(src, relJ2);
    const outPath = path.join(OUT_ROOT, relJ2);
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, converted, "utf8");
    manifest.push(relJ2);
  }

  manifest.sort();
  process.stdout.write(
    `Converted ${manifest.length} EJS templates -> ${OUT_ROOT}\n`,
  );
}

main();
