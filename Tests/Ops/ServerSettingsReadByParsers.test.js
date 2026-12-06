"use strict";

/**
 * Every setting the server reads is read by the shared parsers (#12876).
 *
 * `process.env["X"] === "true"` reads True, TRUE and 1 as false, without a
 * word; `process.env["X"] !== "false"` reads False and 0 as true; parseInt
 * reads 15m as 15, and Number reads two as NaN. The operator sees a setting
 * that does nothing, and nothing says why. The shared parsers -
 * parseBooleanEnvVar, parseEnumEnvVar and parseNumberEnvVar
 * (packages/Common/Server/Utils/EnvParse.ts) and parseIntEnvVar
 * (packages/Common/Server/EnvironmentConfig.ts) - read true and false in any
 * case, keep the default for a value they cannot read, and say so: in the
 * log, and on the Health page of the Admin Dashboard (Environment
 * configuration).
 *
 * So no code under packages/ or ee/ compares process.env with "true" or
 * "false", or hands process.env to parseInt, parseFloat or Number - but for
 * the files ALLOWED names, each for the reason it gives. A function that
 * hands a setting back as it is written, such as getCacheEnvVar (VALKEY_X,
 * else REDIS_X), reads it as process.env does: VALKEY_TLS_ENABLED=True was
 * read as false through it (#12856). Tests, end-to-end
 * suites and what a build makes are not the server, and are not read.
 */

const fs = require("fs");
const path = require("path");
const ts = require("typescript");

const REPOSITORY = path.resolve(__dirname, "..", "..");
const ROOTS = ["packages", "ee"];
const SKIPPED_DIRECTORIES = new Set([
  "node_modules",
  "build",
  "dist",
  "Tests",
  "tests",
  "__tests__",
  "E2E",
]);
const SOURCE_FILE = /\.(ts|tsx|js|mjs|cjs)$/;
const NOT_SERVER_CODE = /\.(test|spec)\.[a-z]+$|\.d\.ts$/;

// Files that read a setting so, and why each may.
const ALLOWED = {
  "packages/Nginx/CertificateFetch.js":
    "The ingress's own process, which loads nothing from Common: it reads PROVISION_SSL exactly as the ingress's run.sh does (and EnvironmentConfig reads it exactly so too), and its own PORT.",
  "packages/Common/UI/esbuild-config.js":
    "Building the frontends, not running OneUptime: `analyze` is a switch of the build.",
  "packages/App/FeatureSet/BrowserRecorder/esbuild.config.js":
    "Building the browser recorder, not running OneUptime: `analyze` is a switch of the build.",
  "packages/Common/UI/esbuild-precompress.js":
    "Building the frontends, not running OneUptime: libuv's own UV_THREADPOOL_SIZE.",
  "packages/MobileApp/playwright.config.js":
    "The mobile app's test runner, not the server.",
};

const SWITCH_WORDS = /^(true|false)$/i;
// Functions that hand a setting back exactly as it is written.
const SETTING_READERS = new Set(["getCacheEnvVar"]);
const READS_SETTINGS = /process\.env|getCacheEnvVar\(/;
const NUMBER_READERS = new Set([
  "parseInt",
  "parseFloat",
  "Number",
  "Number.parseInt",
  "Number.parseFloat",
]);
const COMPARISONS = new Set([
  ts.SyntaxKind.EqualsEqualsEqualsToken,
  ts.SyntaxKind.ExclamationEqualsEqualsToken,
  ts.SyntaxKind.EqualsEqualsToken,
  ts.SyntaxKind.ExclamationEqualsToken,
]);

function sourcesUnder(directory) {
  const found = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name.startsWith(".") || SKIPPED_DIRECTORIES.has(entry.name)) {
      continue;
    }

    const full = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      found.push(...sourcesUnder(full));
    } else if (
      entry.isFile() &&
      SOURCE_FILE.test(entry.name) &&
      !NOT_SERVER_CODE.test(entry.name)
    ) {
      found.push(full);
    }
  }

  return found;
}

function unwrapped(node) {
  let current = node;

  while (
    ts.isParenthesizedExpression(current) ||
    ts.isAsExpression(current) ||
    ts.isNonNullExpression(current)
  ) {
    current = current.expression;
  }

  return current;
}

// process.env
function isProcessEnv(node) {
  const current = unwrapped(node);

  return (
    ts.isPropertyAccessExpression(current) &&
    current.name.text === "env" &&
    ts.isIdentifier(current.expression) &&
    current.expression.text === "process"
  );
}

// process.env.X, process.env["X"], process.env[name], getCacheEnvVar("X")
function readsSetting(node) {
  const current = unwrapped(node);

  if (
    ts.isCallExpression(current) &&
    ts.isIdentifier(current.expression) &&
    SETTING_READERS.has(current.expression.text)
  ) {
    return true;
  }

  return (
    (ts.isPropertyAccessExpression(current) ||
      ts.isElementAccessExpression(current)) &&
    isProcessEnv(current.expression)
  );
}

function holdsSettingRead(node) {
  if (readsSetting(node)) {
    return true;
  }

  return Boolean(ts.forEachChild(node, holdsSettingRead));
}

function isSwitchWord(node) {
  const current = unwrapped(node);

  return (
    (ts.isStringLiteral(current) ||
      ts.isNoSubstitutionTemplateLiteral(current)) &&
    SWITCH_WORDS.test(current.text)
  );
}

// Each place in `text` that reads a setting other than through the parsers.
function unparsedReadsIn(fileName, text) {
  const source = ts.createSourceFile(
    fileName,
    text,
    ts.ScriptTarget.Latest,
    true,
    fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.Unknown,
  );
  const found = [];

  const say = (node) => {
    const line =
      source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;

    found.push(`${line}: ${node.getText(source).replace(/\s+/g, " ")}`);
  };

  const visit = (node) => {
    if (
      ts.isBinaryExpression(node) &&
      COMPARISONS.has(node.operatorToken.kind) &&
      ((readsSetting(node.left) && isSwitchWord(node.right)) ||
        (readsSetting(node.right) && isSwitchWord(node.left)))
    ) {
      say(node);
    }

    if (
      ts.isCallExpression(node) &&
      NUMBER_READERS.has(node.expression.getText(source)) &&
      node.arguments.length > 0 &&
      holdsSettingRead(node.arguments[0])
    ) {
      say(node);
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

function unparsedReadsByFile() {
  const byFile = {};

  for (const root of ROOTS) {
    const directory = path.join(REPOSITORY, root);

    if (!fs.existsSync(directory)) {
      continue;
    }

    for (const file of sourcesUnder(directory)) {
      const text = fs.readFileSync(file, "utf8");

      if (!READS_SETTINGS.test(text)) {
        continue;
      }

      const found = unparsedReadsIn(file, text);

      if (found.length > 0) {
        byFile[path.relative(REPOSITORY, file).split(path.sep).join("/")] =
          found;
      }
    }
  }

  return byFile;
}

describe("a setting the server reads", () => {
  const byFile = unparsedReadsByFile();

  test("is read by the shared parsers: nothing compares process.env with true or false, or hands it to parseInt, parseFloat or Number", () => {
    const unexplained = {};

    for (const [file, found] of Object.entries(byFile)) {
      if (!Object.prototype.hasOwnProperty.call(ALLOWED, file)) {
        unexplained[file] = found;
      }
    }

    // Read it with parseBooleanEnvVar, parseEnumEnvVar, parseNumberEnvVar or parseIntEnvVar instead.
    expect(unexplained).toEqual({});
  });

  test("every file let through still reads a setting so, for the reason it gives", () => {
    const stale = Object.keys(ALLOWED).filter((file) => {
      return !byFile[file];
    });

    expect(stale).toEqual([]);

    for (const reason of Object.values(ALLOWED)) {
      expect(reason.length).toBeGreaterThan(20);
    }
  });
});

describe("what counts as reading a setting other than through the parsers", () => {
  const read = (text) => {
    return unparsedReadsIn("Example.ts", text);
  };

  test("a comparison with true or false, in any case and either way round", () => {
    expect(
      read(
        [
          'const a = process.env["DISABLE_INSTANCE_CHECK_IN"] === "true";',
          'const b = process.env["RUN_DATABASE_MIGRATIONS_ON_BOOT"] !== "false";',
          'const c = "TRUE" == process.env.CAPTCHA_ENABLED;',
          "const d = process.env[name] === `false`;",
          'const e = (process.env["X"] as string) === "True";',
          'const f = getCacheEnvVar("TLS_ENABLED") === "true";',
        ].join("\n"),
      ),
    ).toHaveLength(6);
  });

  test("a number read with parseInt, parseFloat or Number", () => {
    expect(
      read(
        [
          'const a = parseInt(process.env["IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW"] || "", 10);',
          'const b = parseFloat(process.env["AVERAGE_LOG_ROW_SIZE_IN_BYTES"]!);',
          "const c = Number(process.env.VALKEY_DB) || 0;",
          'const d = Number.parseInt((process.env["PORT"] || "").trim(), 10);',
        ].join("\n"),
      ),
    ).toHaveLength(4);
  });

  test("not the parsers, another word, or a comment", () => {
    expect(
      read(
        [
          'const a = parseBooleanEnvVar("DISABLE_INSTANCE_CHECK_IN", false);',
          'const b = parseIntEnvVar("IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW", 15);',
          'const c = process.env["NODE_ENV"] === "production";',
          '// process.env["DISABLE_TELEMETRY"] === "true" used to be read so.',
          "const d = parseInt(rawText, 10);",
          'const e = String(process.env["X"]) === "1";',
        ].join("\n"),
      ),
    ).toEqual([]);
  });
});
