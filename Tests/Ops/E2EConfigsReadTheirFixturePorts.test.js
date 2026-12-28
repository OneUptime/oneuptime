"use strict";

/**
 * Every Playwright config in packages/E2E waits on, and browses, the port
 * its fixture server listens on, whatever the environment says.
 *
 * A focused UI suite's fixture server takes its port from a variable, with
 * a default (MonitorOverview/Fixture/server.js reads
 * MONITOR_OVERVIEW_FIXTURE_PORT, 4223), so a second checkout can run the
 * suite beside the first: MONITOR_OVERVIEW_FIXTURE_PORT=4720 CI=1 npm run
 * test-monitor-overview-ui. That works only when the config reads the same
 * variable for its baseURL and its webServer's url. Eight configs wrote the
 * default there instead (#13637). With the variable set, the server
 * listened on the new port while Playwright waited on the old one until
 * its webServer timed out. Unset, a second checkout's run failed to start,
 * or - outside CI, where a server already listening is reused - quietly
 * tested the first checkout's server.
 *
 * So, for each webServer of each config that runs a fixture server
 * (`node <file>.js`), every port variable the server reads
 * (process.env.<NAME>, a NAME with a PORT part) is
 *   - read by the config too, as process.env["<NAME>"], with the server's
 *     default, or
 *   - handed to the server in that webServer's env, as the guided setups
 *     hand the journeys' fixture a port of each suite's own;
 * and neither that webServer's url or port nor the config's baseURL writes
 * its port as a number.
 *
 * Nor does a spec of the suite (the TypeScript under its testDir, but for
 * its fixture's): the specs of four of those suites wrote the default port
 * too, in the routes that let only the fixture's requests through and in
 * the origin a clipboard permission is granted to, so with the variable set
 * their tests still failed (#13637). A spec reads the port as the config
 * does, or from baseURL. A default port given to a read of the environment
 * or of baseURL (`baseURL || "http://127.0.0.1:4233"`), or the base a
 * relative URL is read against (`new URL(href, "http://127.0.0.1:4233")`),
 * is not where the page is, and is left alone. The specs that quote a port
 * as data and open nothing on it are listed below with why.
 *
 * A fixture server that reads no port variable listens on a port written
 * into it, and its config names the same number. Any such config must be
 * listed below (empty today: Alerts and Pencil Button moved to port
 * variables in #13645), so that a server which reads its port in a way this
 * cannot see is not passed unread. The list only holds configs that still
 * exist and whose fixture server still reads no port variable.
 *
 * And no two fixture servers listen on one port by default: the port each
 * webServer waits on, and each port its server takes from a variable (as the
 * config hands it, reads it, or the server defaults it), with no variable
 * set. A suite run beside another on one machine either fails to start on a
 * port the other holds or, outside CI, where a server already listening is
 * reused, quietly tests the other's fixture. Scripts/RunUiSuites.js keeps two
 * of App Test's suites off one port, but only by the ports their configs
 * wait on, so not by a second port such as Session Replay's recorded site,
 * and not on a laptop. That site was on 4213, SLO burn rate's port, and four
 * pairs of suites shared 4223, 4341, 4371 and 4397 (#13637). Suites that run
 * one fixture server share its port, as the Security Operations suites do.
 */

const fs = require("fs");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const E2E_DIR = path.join(REPO_ROOT, "packages", "E2E");

/*
 * Configs whose fixture server listens on a fixed port on purpose, keyed by
 * config name with why. Empty: every fixture server today reads its port
 * from a variable (#13645 moved Alerts and Pencil Button off fixed ports).
 */
const FIXTURE_ON_A_FIXED_PORT = {};

const SPECS_THAT_ONLY_QUOTE_A_PORT = {
  "Lighthouse/Results.spec.ts":
    "turns sample Lighthouse results into sentences; the URLs in them name the proxy's default port, and it opens none of them",
};

// Under a testDir: the fixture's own files, and what is built or installed.
const NOT_SPECS = new Set([
  "Fixture",
  "node_modules",
  "build",
  "dist",
  "test-results",
]);

// A variable with a PORT part: SESSION_REPLAY_ASSET_PORT, PORT; not REPORT_DIR.
const PORT_VARIABLE = /(?:^|_)PORT(?:_|$)/;
// A URL that writes its port as a number: http://127.0.0.1:4221/...
const URL_WITH_PORT = /^[a-z][a-z0-9+.-]*:\/\/[^/?#]*:\d+/i;
const PORT_NUMBER = /^\d+$/;
/*
 * The fixture server a webServer's command runs: node Topology/server.js,
 * or node --enable-source-maps Topology/server.js.
 */
const NODE_COMMAND = /^\s*node\s+(?:--\S+\s+)*(\S+\.[cm]?js)(?:\s|$)/;
// Calls a port is read through before its default: Number(process.env.X) || 4223.
const PORT_PARSERS = new Set(["Number", "parseInt", "String"]);
// The port of a loopback URL written out: //127.0.0.1:4213, //localhost:4213.
const LOOPBACK_URL_PORT = /\/\/(?:127\.0\.0\.1|localhost|\[::1\]):(\d+)/g;
const SESSION_REPLAY_CONFIG = "playwright.session-replay-ui.config.ts";
const SESSION_REPLAY_SERVER = "SessionReplay/Fixture/server.js";

function parse(file, source) {
  return ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
    /\.tsx?$/.test(file) ? ts.ScriptKind.TS : ts.ScriptKind.JS,
  );
}

function readIfThere(file) {
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
}

function relativeToE2E(file) {
  return path.relative(E2E_DIR, file).split(path.sep).join("/");
}

// The value of `name` in an object literal, or undefined.
function propertyOf(objectLiteral, name) {
  for (const property of objectLiteral.properties) {
    if (
      ts.isPropertyAssignment(property) &&
      (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name)) &&
      property.name.text === name
    ) {
      return property.initializer;
    }
  }

  return undefined;
}

// The object literal handed to defineConfig(...), or null.
function configObjectOf(sourceFile) {
  let found = null;

  function visit(node) {
    if (
      !found &&
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "defineConfig" &&
      node.arguments[0] &&
      ts.isObjectLiteralExpression(node.arguments[0])
    ) {
      found = node.arguments[0];
      return;
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);

  return found;
}

function isProcessEnv(node) {
  return (
    ts.isPropertyAccessExpression(node) &&
    ts.isIdentifier(node.expression) &&
    node.expression.text === "process" &&
    node.name.text === "env"
  );
}

/*
 * The default a read of the environment is given beside it - the literal
 * after `||` or `??`, through Number(...) or the like - or null.
 */
function defaultOf(read) {
  let value = read;

  if (
    ts.isCallExpression(value.parent) &&
    ts.isIdentifier(value.parent.expression) &&
    PORT_PARSERS.has(value.parent.expression.text) &&
    value.parent.arguments[0] === value
  ) {
    value = value.parent;
  }

  const parent = value.parent;

  if (
    parent &&
    ts.isBinaryExpression(parent) &&
    parent.left === value &&
    (parent.operatorToken.kind === ts.SyntaxKind.BarBarToken ||
      parent.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken) &&
    (ts.isStringLiteralLike(parent.right) || ts.isNumericLiteral(parent.right))
  ) {
    return parent.right.text;
  }

  return null;
}

/*
 * The port variables a file reads (process.env.NAME, process.env["NAME"]),
 * by name, each with the default it is given (null for none).
 */
function portVariablesReadIn(sourceFile) {
  const variables = new Map();

  function visit(node) {
    let name = null;

    if (ts.isPropertyAccessExpression(node) && isProcessEnv(node.expression)) {
      name = node.name.text;
    } else if (
      ts.isElementAccessExpression(node) &&
      isProcessEnv(node.expression) &&
      ts.isStringLiteralLike(node.argumentExpression)
    ) {
      name = node.argumentExpression.text;
    }

    if (
      name !== null &&
      PORT_VARIABLE.test(name) &&
      (!variables.has(name) || variables.get(name) === null)
    ) {
      variables.set(name, defaultOf(node));
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);

  return variables;
}

// A config's webServer entries: the object, or each object of the array.
function webServersOf(config) {
  const webServer = propertyOf(config, "webServer");

  if (webServer && ts.isObjectLiteralExpression(webServer)) {
    return [webServer];
  }

  if (webServer && ts.isArrayLiteralExpression(webServer)) {
    return webServer.elements.filter((element) => {
      return ts.isObjectLiteralExpression(element);
    });
  }

  return [];
}

/*
 * The directory a webServer's command runs in: the config's own unless its
 * cwd says otherwise, as __dirname or path.resolve(__dirname, "...") does;
 * null for a cwd this cannot read.
 */
function directoryOf(webServer) {
  const cwd = propertyOf(webServer, "cwd");

  if (!cwd) {
    return E2E_DIR;
  }

  const callsPath =
    !ts.isCallExpression(cwd) ||
    (ts.isPropertyAccessExpression(cwd.expression) &&
      ts.isIdentifier(cwd.expression.expression) &&
      cwd.expression.expression.text === "path" &&
      ["resolve", "join"].includes(cwd.expression.name.text));
  const parts = ts.isCallExpression(cwd) ? [...cwd.arguments] : [cwd];
  const readable =
    parts.length > 0 &&
    parts.every((part) => {
      return (
        (ts.isIdentifier(part) && part.text === "__dirname") ||
        ts.isStringLiteralLike(part)
      );
    });

  if (!callsPath || !readable) {
    return null;
  }

  return path.resolve(
    E2E_DIR,
    ...parts.map((part) => {
      return ts.isIdentifier(part) ? E2E_DIR : part.text;
    }),
  );
}

// What a webServer's env hands its command as a variable, or undefined.
function handedValueOf(webServer, variable) {
  const env = propertyOf(webServer, "env");

  if (!env || !ts.isObjectLiteralExpression(env)) {
    return undefined;
  }

  for (const property of env.properties) {
    if (
      ts.isPropertyAssignment(property) &&
      (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name)) &&
      property.name.text === variable
    ) {
      return property.initializer;
    }

    if (
      ts.isShorthandPropertyAssignment(property) &&
      property.name.text === variable
    ) {
      return property.name;
    }
  }

  return undefined;
}

// The baseURL of the config's use and of each project's, with where it is.
function baseUrlsOf(config, sourceFile) {
  const found = [];
  const use = propertyOf(config, "use");

  if (use && ts.isObjectLiteralExpression(use) && propertyOf(use, "baseURL")) {
    found.push(["its use", propertyOf(use, "baseURL")]);
  }

  const projects = propertyOf(config, "projects");

  if (projects && ts.isArrayLiteralExpression(projects)) {
    for (const project of projects.elements) {
      const projectUse = ts.isObjectLiteralExpression(project)
        ? propertyOf(project, "use")
        : undefined;

      if (
        projectUse &&
        ts.isObjectLiteralExpression(projectUse) &&
        propertyOf(projectUse, "baseURL")
      ) {
        const name = propertyOf(project, "name");

        found.push([
          `project ${name ? name.getText(sourceFile) : "(unnamed)"}'s use`,
          propertyOf(projectUse, "baseURL"),
        ]);
      }
    }
  }

  return found;
}

// Whether a url, port or baseURL writes its port as a number.
function writesItsPort(value) {
  if (ts.isNumericLiteral(value)) {
    return true;
  }

  if (ts.isStringLiteralLike(value)) {
    return URL_WITH_PORT.test(value.text) || PORT_NUMBER.test(value.text);
  }

  return ts.isTemplateExpression(value) && URL_WITH_PORT.test(value.head.text);
}

// The consts a file declares at its top, by name: what each is set to.
function constantsOf(sourceFile) {
  const constants = new Map();

  for (const statement of sourceFile.statements) {
    if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (ts.isIdentifier(declaration.name) && declaration.initializer) {
          constants.set(declaration.name.text, declaration.initializer);
        }
      }
    }
  }

  return constants;
}

/*
 * What an expression of a config comes to when no variable is set: a
 * literal's text; the default beside a read of the environment
 * (`|| "4223"`); what the const an identifier names comes to; a template's
 * text with each of its parts read so. Null for anything else.
 */
function defaultValueOf(expression, constants, depth = 0) {
  if (!expression || depth > 20) {
    return null;
  }

  if (ts.isStringLiteralLike(expression) || ts.isNumericLiteral(expression)) {
    return expression.text;
  }

  if (
    ts.isParenthesizedExpression(expression) ||
    ts.isAsExpression(expression) ||
    ts.isNonNullExpression(expression)
  ) {
    return defaultValueOf(expression.expression, constants, depth + 1);
  }

  if (
    ts.isBinaryExpression(expression) &&
    (expression.operatorToken.kind === ts.SyntaxKind.BarBarToken ||
      expression.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken)
  ) {
    const left = defaultValueOf(expression.left, constants, depth + 1);

    return left !== null
      ? left
      : defaultValueOf(expression.right, constants, depth + 1);
  }

  if (
    ts.isCallExpression(expression) &&
    ts.isIdentifier(expression.expression) &&
    PORT_PARSERS.has(expression.expression.text) &&
    expression.arguments.length > 0
  ) {
    return defaultValueOf(expression.arguments[0], constants, depth + 1);
  }

  if (ts.isIdentifier(expression)) {
    return constants.has(expression.text)
      ? defaultValueOf(constants.get(expression.text), constants, depth + 1)
      : null;
  }

  if (ts.isTemplateExpression(expression)) {
    let text = expression.head.text;

    for (const span of expression.templateSpans) {
      const part = defaultValueOf(span.expression, constants, depth + 1);

      if (part === null) {
        return null;
      }

      text += part + span.literal.text;
    }

    return text;
  }

  return null;
}

// The port a url or port of a config comes to, or null.
function portIn(value) {
  if (value === null) {
    return null;
  }

  if (PORT_NUMBER.test(value)) {
    return value;
  }

  try {
    return new URL(value).port || null;
  } catch {
    return null;
  }
}

// The testDir a config names, as a path, or null.
function testDirectoryOf(config) {
  const testDir = propertyOf(config, "testDir");

  return testDir && ts.isStringLiteralLike(testDir)
    ? path.resolve(E2E_DIR, testDir.text)
    : null;
}

// The TypeScript a suite's specs are written in, under its testDir.
function specFilesUnder(directory) {
  const found = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name.startsWith(".") || NOT_SPECS.has(entry.name)) {
      continue;
    }

    const full = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      found.push(...specFilesUnder(full));
    } else if (/\.tsx?$/.test(entry.name)) {
      found.push(full);
    }
  }

  return found.sort();
}

// Whether a string is the default of another value: `x || "4213"`.
function isAFallback(node) {
  const literal = ts.isTemplateHead(node) ? node.parent : node;
  const parent = literal.parent;

  return (
    Boolean(parent) &&
    ts.isBinaryExpression(parent) &&
    parent.right === literal &&
    (parent.operatorToken.kind === ts.SyntaxKind.BarBarToken ||
      parent.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken)
  );
}

// Whether a string is the base a URL is read against: new URL(href, base).
function isAParseBase(node) {
  const parent = node.parent;

  return (
    Boolean(parent) &&
    ts.isNewExpression(parent) &&
    ts.isIdentifier(parent.expression) &&
    parent.expression.text === "URL" &&
    Boolean(parent.arguments) &&
    parent.arguments[1] === node
  );
}

/*
 * Where a file writes one of the given ports as its own, by line: a string
 * that is the port ("4213", what a route compares URL.port with) or a
 * loopback URL on it ("http://127.0.0.1:4212"). A fallback or a parse base
 * (above) is not one.
 */
function writtenPortsIn(file, source, ports) {
  const sourceFile = parse(file, source);
  const found = [];

  function visit(node) {
    if (
      ts.isStringLiteralLike(node) ||
      ts.isTemplateHead(node) ||
      ts.isTemplateMiddle(node) ||
      ts.isTemplateTail(node)
    ) {
      const port = [...ports].find((candidate) => {
        return (
          node.text === candidate ||
          [...node.text.matchAll(LOOPBACK_URL_PORT)].some((match) => {
            return match[1] === candidate;
          })
        );
      });

      if (port && !isAFallback(node) && !isAParseBase(node)) {
        found.push({
          line:
            sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile))
              .line + 1,
          port,
        });
      }
    }

    ts.forEachChild(node, visit);
  }

  visit(sourceFile);

  return found;
}

/*
 * How a config finds the ports of the fixture servers it runs: what is
 * wrong with it, as sentences; the fixture servers whose port comes from a
 * variable, and those that read no port variable (paths relative to
 * packages/E2E); the ports each listens on and is waited on at when no
 * variable is set; and the config's testDir. readFile(absolutePath) gives a
 * server's source, or null when there is none.
 */
function portsOf(file, source, readFile = readIfThere) {
  const sourceFile = parse(file, source);
  const config = configObjectOf(sourceFile);
  const reading = {
    problems: [],
    fromAVariable: [],
    fixedPort: [],
    defaultPorts: [],
    testDirectory: config ? testDirectoryOf(config) : null,
  };

  if (!config) {
    reading.problems.push("no defineConfig({ ... }) to read");
    return reading;
  }

  const read = portVariablesReadIn(sourceFile);
  const constants = constantsOf(sourceFile);
  const listenedOn = (port, server, fromAVariable) => {
    const known = reading.defaultPorts.some((entry) => {
      return entry.port === port && entry.server === server;
    });

    if (port !== null && PORT_NUMBER.test(port) && !known) {
      reading.defaultPorts.push({ port, server, fromAVariable });
    }
  };

  for (const webServer of webServersOf(config)) {
    const command = propertyOf(webServer, "command");
    const script =
      command && ts.isStringLiteralLike(command)
        ? NODE_COMMAND.exec(command.text)
        : null;

    if (!script) {
      continue;
    }

    const directory = directoryOf(webServer);

    if (directory === null) {
      reading.problems.push(
        `its webServer runs ${script[1]} from a cwd this cannot read (${propertyOf(webServer, "cwd").getText(sourceFile)})`,
      );
      continue;
    }

    const serverPath = path.resolve(directory, script[1]);
    const server = relativeToE2E(serverPath);
    const serverSource = readFile(serverPath);

    if (serverSource === null) {
      reading.problems.push(`its webServer runs ${server}, which is not there`);
      continue;
    }

    const listensOn = portVariablesReadIn(parse(serverPath, serverSource));

    for (const key of ["url", "port"]) {
      listenedOn(
        portIn(defaultValueOf(propertyOf(webServer, key), constants)),
        server,
        listensOn.size > 0,
      );
    }

    if (listensOn.size === 0) {
      reading.fixedPort.push(server);
      continue;
    }

    reading.fromAVariable.push(server);

    for (const [variable, serverDefault] of listensOn) {
      const handed = handedValueOf(webServer, variable);

      listenedOn(
        handed !== undefined
          ? portIn(defaultValueOf(handed, constants))
          : read.has(variable)
            ? read.get(variable)
            : serverDefault,
        server,
        true,
      );

      if (!read.has(variable) && handed === undefined) {
        reading.problems.push(
          `${server} listens on the port ${variable} names (${serverDefault || "no default"}), which the config neither reads nor hands it in its webServer's env`,
        );
      } else if (read.has(variable) && read.get(variable) !== serverDefault) {
        reading.problems.push(
          `it reads ${variable} with the default ${read.get(variable) || "none"}, and ${server} with ${serverDefault || "none"}`,
        );
      }
    }

    for (const key of ["url", "port"]) {
      const value = propertyOf(webServer, key);

      if (value && writesItsPort(value)) {
        reading.problems.push(
          `its webServer's ${key} writes the port as a number (${value.getText(sourceFile)}), though ${server} takes its port from ${[...listensOn.keys()].join(" and ")}`,
        );
      }
    }
  }

  if (reading.fromAVariable.length > 0) {
    for (const [where, baseURL] of baseUrlsOf(config, sourceFile)) {
      if (writesItsPort(baseURL)) {
        reading.problems.push(
          `${where} writes the port of its baseURL as a number (${baseURL.getText(sourceFile)}), though its fixture server takes its port from a variable`,
        );
      }
    }
  }

  return reading;
}

/*
 * Each port that more than one fixture server listens on by default, with
 * the configs that run each server on it, as sentences. Configs that run one
 * server on a port share it.
 */
function sharedDefaultPortsIn(readingsByConfig) {
  const byPort = new Map();

  for (const [name, reading] of readingsByConfig) {
    for (const { port, server } of reading.defaultPorts) {
      const servers = byPort.get(port) || new Map();

      servers.set(server, [...(servers.get(server) || []), name]);
      byPort.set(port, servers);
    }
  }

  return [...byPort]
    .filter(([, servers]) => {
      return servers.size > 1;
    })
    .sort(([a], [b]) => {
      return Number(a) - Number(b);
    })
    .map(([port, servers]) => {
      return `${port}: ${[...servers]
        .map(([server, names]) => {
          return `${server} (${names.join(", ")})`;
        })
        .join(" and ")}`;
    });
}

const configs = fs
  .readdirSync(E2E_DIR)
  .filter((name) => {
    return /^playwright\..*config\.ts$/.test(name);
  })
  .sort();

const readings = new Map(
  configs.map((name) => {
    return [
      name,
      portsOf(name, fs.readFileSync(path.join(E2E_DIR, name), "utf8")),
    ];
  }),
);

/*
 * Where the specs of each suite whose fixture server takes its port from a
 * variable write one of that server's default ports: once per line, though
 * several configs may share a testDir.
 */
function portsWrittenInSpecs() {
  const found = new Map();

  for (const [name, reading] of readings) {
    const servers = new Map(
      reading.defaultPorts
        .filter((entry) => {
          return entry.fromAVariable;
        })
        .map((entry) => {
          return [entry.port, entry.server];
        }),
    );

    if (
      servers.size === 0 ||
      !reading.testDirectory ||
      !fs.existsSync(reading.testDirectory)
    ) {
      continue;
    }

    for (const file of specFilesUnder(reading.testDirectory)) {
      const spec = relativeToE2E(file);

      for (const { line, port } of writtenPortsIn(
        file,
        fs.readFileSync(file, "utf8"),
        new Set(servers.keys()),
      )) {
        if (!found.has(`${spec}:${line}`)) {
          found.set(`${spec}:${line}`, {
            spec,
            line,
            port,
            server: servers.get(port),
            config: name,
          });
        }
      }
    }
  }

  return [...found.values()];
}

const writtenInSpecs = portsWrittenInSpecs();

describe("the reader of a config's fixture ports", () => {
  const configOf = ({ before = "", use, webServer, more = "" }) => {
    return `import { defineConfig, devices } from "@playwright/test";
import path from "path";
${before}
export default defineConfig({
  testDir: "./Suite",
  ${more}
  use: ${use},
  webServer: ${webServer},
});`;
  };
  const serversAt = (servers) => {
    return (absolutePath) => {
      const name = relativeToE2E(absolutePath);

      return Object.prototype.hasOwnProperty.call(servers, name)
        ? servers[name]
        : null;
    };
  };
  const SERVER =
    "const port = Number(process.env.SUITE_FIXTURE_PORT || 4223);\nserver.listen(port);";
  const READS_ITS_PORT =
    'const port: string = process.env["SUITE_FIXTURE_PORT"] || "4223";';
  const ITS_PORT = "`http://127.0.0.1:${port}`";

  test("passes a config that reads its server's variable, with its default, for baseURL and url (Monitor Overview's)", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          before: READS_ITS_PORT,
          use: `{ baseURL: ${ITS_PORT}, timezoneId: "UTC" }`,
          webServer: `{ command: "node Suite/Fixture/server.js", cwd: path.resolve(__dirname), url: ${ITS_PORT}, reuseExistingServer: !process.env["CI"] }`,
        }),
        serversAt({ "Suite/Fixture/server.js": SERVER }),
      ),
    ).toEqual({
      problems: [],
      fromAVariable: ["Suite/Fixture/server.js"],
      fixedPort: [],
      defaultPorts: [
        {
          port: "4223",
          server: "Suite/Fixture/server.js",
          fromAVariable: true,
        },
      ],
      testDirectory: path.join(E2E_DIR, "Suite"),
    });
  });

  test("passes a config that hands its server the variable in env (the guided setups')", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          before:
            'const port: string = process.env["GUIDED_SETUP_FIXTURE_PORT"] || "4852";',
          use: `{ baseURL: ${ITS_PORT} }`,
          webServer: `{ command: "node Journeys/Fixture/server.js", url: ${ITS_PORT}, env: { JOURNEYS_FIXTURE_PORT: port, JOURNEYS_FIXTURE_OUTPUT: "out" } }`,
        }),
        serversAt({
          "Journeys/Fixture/server.js":
            "const port = Number(process.env.JOURNEYS_FIXTURE_PORT || 4831);",
        }),
      ).problems,
    ).toEqual([]);
  });

  test("fails a config that writes the port its server takes from a variable (#13637)", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          use: '{ baseURL: "http://127.0.0.1:4223" }',
          webServer:
            '{ command: "node Suite/Fixture/server.js", cwd: path.resolve(__dirname), url: "http://127.0.0.1:4223" }',
        }),
        serversAt({ "Suite/Fixture/server.js": SERVER }),
      ).problems,
    ).toEqual([
      "Suite/Fixture/server.js listens on the port SUITE_FIXTURE_PORT names (4223), which the config neither reads nor hands it in its webServer's env",
      'its webServer\'s url writes the port as a number ("http://127.0.0.1:4223"), though Suite/Fixture/server.js takes its port from SUITE_FIXTURE_PORT',
      'its use writes the port of its baseURL as a number ("http://127.0.0.1:4223"), though its fixture server takes its port from a variable',
    ]);
  });

  test("fails a config that reads the variable but still writes the port: as a port, in a template or in a project", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          before: READS_ITS_PORT,
          more: 'projects: [{ name: "chromium", use: { baseURL: "http://localhost:4223" } }],',
          use: "{ baseURL: `http://127.0.0.1:4223/${path.sep}` }",
          webServer: `{ command: "node Suite/Fixture/server.js", url: ${ITS_PORT}, port: 4223 }`,
        }),
        serversAt({ "Suite/Fixture/server.js": SERVER }),
      ).problems,
    ).toEqual([
      "its webServer's port writes the port as a number (4223), though Suite/Fixture/server.js takes its port from SUITE_FIXTURE_PORT",
      "its use writes the port of its baseURL as a number (`http://127.0.0.1:4223/${path.sep}`), though its fixture server takes its port from a variable",
      'project "chromium"\'s use writes the port of its baseURL as a number ("http://localhost:4223"), though its fixture server takes its port from a variable',
    ]);
  });

  test("fails a config whose default is not its server's, read after `||` or `??`, or through Number(...)", () => {
    const withServer = (server) => {
      return portsOf(
        "a.ts",
        configOf({
          before: READS_ITS_PORT,
          use: `{ baseURL: ${ITS_PORT} }`,
          webServer: `{ command: "node Suite/Fixture/server.js", url: ${ITS_PORT} }`,
        }),
        serversAt({ "Suite/Fixture/server.js": server }),
      ).problems;
    };

    expect(withServer(SERVER)).toEqual([]);
    expect(
      withServer('const port = process.env["SUITE_FIXTURE_PORT"] ?? "4223";'),
    ).toEqual([]);
    expect(
      withServer(
        "const port = Number(process.env.SUITE_FIXTURE_PORT) || 4223;",
      ),
    ).toEqual([]);
    expect(
      withServer(
        "const port = Number(process.env.SUITE_FIXTURE_PORT || 4224);",
      ),
    ).toEqual([
      "it reads SUITE_FIXTURE_PORT with the default 4223, and Suite/Fixture/server.js with 4224",
    ]);
    expect(
      withServer("const port = Number(process.env.SUITE_FIXTURE_PORT);"),
    ).toEqual([
      "it reads SUITE_FIXTURE_PORT with the default 4223, and Suite/Fixture/server.js with none",
    ]);
  });

  test("fails a server's second port that the config neither reads nor hands it (Session Replay's recorded site), and reads no variable that only looks like a port", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          before: READS_ITS_PORT,
          use: `{ baseURL: ${ITS_PORT} }`,
          webServer: `{ command: "node Suite/Fixture/server.js", url: ${ITS_PORT} }`,
        }),
        serversAt({
          "Suite/Fixture/server.js": `${SERVER}\nconst assetPort = Number(process.env.SUITE_ASSET_PORT || 4224);\nconst report = process.env.REPORT_DIR || "out";\nconst exported = process.env["EXPORT_PATH"];`,
        }),
      ).problems,
    ).toEqual([
      "Suite/Fixture/server.js listens on the port SUITE_ASSET_PORT names (4224), which the config neither reads nor hands it in its webServer's env",
    ]);
  });

  test("reads each of several webServers from its own cwd, past node's options, and passes over commands that run no fixture server", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          before: READS_ITS_PORT,
          use: `{ baseURL: ${ITS_PORT} }`,
          webServer: `[{ command: "node Suite/Fixture/server.js", url: ${ITS_PORT} }, { command: "node --enable-source-maps server.js", cwd: path.resolve(__dirname, "Other"), url: "http://127.0.0.1:4225" }, { command: \`\${tsNode} Index.ts\`, url: "http://127.0.0.1:4226" }, { command: "npm start", url: "http://127.0.0.1:4227" }]`,
        }),
        serversAt({
          "Suite/Fixture/server.js": SERVER,
          "Other/server.js":
            "const port = Number(process.env.OTHER_FIXTURE_PORT || 4225);",
        }),
      ),
    ).toEqual({
      problems: [
        "Other/server.js listens on the port OTHER_FIXTURE_PORT names (4225), which the config neither reads nor hands it in its webServer's env",
        'its webServer\'s url writes the port as a number ("http://127.0.0.1:4225"), though Other/server.js takes its port from OTHER_FIXTURE_PORT',
      ],
      fromAVariable: ["Suite/Fixture/server.js", "Other/server.js"],
      fixedPort: [],
      defaultPorts: [
        {
          port: "4223",
          server: "Suite/Fixture/server.js",
          fromAVariable: true,
        },
        { port: "4225", server: "Other/server.js", fromAVariable: true },
      ],
      testDirectory: path.join(E2E_DIR, "Suite"),
    });
  });

  test("names a fixture server that reads no port variable, one that is not there, and a cwd it cannot read", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          use: '{ baseURL: "http://127.0.0.1:4211" }',
          webServer:
            '[{ command: "node Fixed/server.js", url: "http://127.0.0.1:4211" }, { command: "node Gone/server.js", url: "http://127.0.0.1:4212" }, { command: "node Away/server.js", cwd: process.cwd(), url: "http://127.0.0.1:4213" }]',
        }),
        serversAt({
          "Fixed/server.js": "const port = 4211;\nserver.listen(port);",
        }),
      ),
    ).toEqual({
      problems: [
        "its webServer runs Gone/server.js, which is not there",
        "its webServer runs Away/server.js from a cwd this cannot read (process.cwd())",
      ],
      fromAVariable: [],
      fixedPort: ["Fixed/server.js"],
      defaultPorts: [
        { port: "4211", server: "Fixed/server.js", fromAVariable: false },
      ],
      testDirectory: path.join(E2E_DIR, "Suite"),
    });
  });

  test("reads a config that is not one as such", () => {
    expect(portsOf("a.ts", "export default {};").problems).toEqual([
      "no defineConfig({ ... }) to read",
    ]);
  });

  test("reads what a config's port comes to with no variable set: a literal, a read's default, a const, a template, a call of Number", () => {
    const sourceFile = parse(
      "a.ts",
      [
        'const port: string = process.env["SUITE_FIXTURE_PORT"] || "4223";',
        "const other: number = Number(process.env.OTHER_PORT ?? 4224);",
        "const same: string = port;",
        "const url: string = `http://127.0.0.1:${same}/dashboard`;",
        'const unset: string | undefined = process.env["NONE_PORT"];',
        "const unknown: string = `http://127.0.0.1:${somewhere()}`;",
      ].join("\n"),
    );
    const constants = constantsOf(sourceFile);
    const valueOf = (name) => {
      return defaultValueOf(constants.get(name), constants);
    };

    expect(valueOf("port")).toBe("4223");
    expect(valueOf("other")).toBe("4224");
    expect(valueOf("same")).toBe("4223");
    expect(valueOf("url")).toBe("http://127.0.0.1:4223/dashboard");
    expect(portIn(valueOf("url"))).toBe("4223");
    expect(valueOf("unset")).toBeNull();
    expect(valueOf("unknown")).toBeNull();
  });

  test("takes the ports a webServer hands its server in env, a second one among them (Session Replay's recorded site), over the server's own defaults", () => {
    expect(
      portsOf(
        "a.ts",
        configOf({
          before: `${READS_ITS_PORT}\nconst assetPort: string = process.env["SUITE_ASSET_PORT"] || "4226";`,
          use: `{ baseURL: ${ITS_PORT} }`,
          webServer: `{ command: "node Suite/Fixture/server.js", url: ${ITS_PORT}, env: { SUITE_FIXTURE_PORT: port, SUITE_ASSET_PORT: assetPort } }`,
        }),
        serversAt({
          "Suite/Fixture/server.js": `${SERVER}\nconst assetPort = Number(process.env.SUITE_ASSET_PORT || 4226);`,
        }),
      ).defaultPorts,
    ).toEqual([
      { port: "4223", server: "Suite/Fixture/server.js", fromAVariable: true },
      { port: "4226", server: "Suite/Fixture/server.js", fromAVariable: true },
    ]);
    // The guided setups hand the journeys' fixture a port of their own.
    expect(
      portsOf(
        "a.ts",
        configOf({
          before:
            'const port: string = process.env["GUIDED_SETUP_FIXTURE_PORT"] || "4852";',
          use: `{ baseURL: ${ITS_PORT} }`,
          webServer: `{ command: "node Journeys/Fixture/server.js", url: ${ITS_PORT}, env: { JOURNEYS_FIXTURE_PORT: port } }`,
        }),
        serversAt({
          "Journeys/Fixture/server.js":
            "const port = Number(process.env.JOURNEYS_FIXTURE_PORT || 4831);",
        }),
      ).defaultPorts,
    ).toEqual([
      {
        port: "4852",
        server: "Journeys/Fixture/server.js",
        fromAVariable: true,
      },
    ]);
  });

  test("finds a spec that writes its fixture's port, as the port or in a loopback URL, and nowhere else", () => {
    const written = (line) => {
      return writtenPortsIn("a.spec.ts", line, new Set(["4213", "4212"])).map(
        (found) => {
          return found.port;
        },
      );
    };

    // What a route compares URL.port with, and an origin.
    expect(written('const PORT: string = "4213";')).toEqual(["4213"]);
    expect(written('if (target.port === "4213") {}')).toEqual(["4213"]);
    expect(written('const origin: string = "http://127.0.0.1:4212";')).toEqual([
      "4212",
    ]);
    expect(
      written("const page: string = `http://localhost:4212/${x}`;"),
    ).toEqual(["4212"]);
    // Read as the config does, or from baseURL.
    expect(
      written(
        'const PORT: string = process.env["SLO_BURN_RATE_FIXTURE_PORT"] || "4213";',
      ),
    ).toEqual([]);
    expect(
      written(
        'const origin: string = new URL(baseURL || "http://127.0.0.1:4212").origin;',
      ),
    ).toEqual([]);
    expect(
      written('const url: URL = new URL(href, "http://127.0.0.1:4212");'),
    ).toEqual([]);
    // Another number, another port, another host.
    expect(written('const id: string = "42130";')).toEqual([]);
    expect(written("const count: number = 4213;")).toEqual([]);
    expect(written('const other: string = "http://127.0.0.1:42120";')).toEqual(
      [],
    );
    expect(written('const site: string = "https://example.com:4212";')).toEqual(
      [],
    );
  });
});

describe("every Playwright config in packages/E2E waits on the port its fixture server listens on", () => {
  test("the configs and their fixture servers are found (the check below is not vacuous)", () => {
    expect(configs.length).toBeGreaterThan(100);
    expect(
      readings.get("playwright.monitor-overview-ui.config.ts").fromAVariable,
    ).toEqual(["MonitorOverview/Fixture/server.js"]);
    expect(
      readings.get("playwright.journeys-ui.config.ts").fromAVariable,
    ).toEqual(["Journeys/Fixture/server.js", "AskAi/Fixture/server.js"]);
    // Alerts and Pencil Button read their own port variables (#13645).
    const alertsConfigVariables = portVariablesReadIn(
      parse(
        "playwright.alerts.config.ts",
        fs.readFileSync(
          path.join(E2E_DIR, "playwright.alerts.config.ts"),
          "utf8",
        ),
      ),
    );
    const pencilButtonConfigVariables = portVariablesReadIn(
      parse(
        "playwright.pencil-button.config.ts",
        fs.readFileSync(
          path.join(E2E_DIR, "playwright.pencil-button.config.ts"),
          "utf8",
        ),
      ),
    );
    expect([...alertsConfigVariables]).toEqual([
      ["ALERTS_FIXTURE_PORT", "4211"],
    ]);
    expect(readings.get("playwright.alerts.config.ts").fromAVariable).toEqual([
      "Alerts/server.js",
    ]);
    expect(readings.get("playwright.alerts.config.ts").defaultPorts).toEqual([
      { port: "4211", server: "Alerts/server.js", fromAVariable: true },
    ]);
    expect([...pencilButtonConfigVariables]).toEqual([
      ["PENCIL_BUTTON_FIXTURE_PORT", "4208"],
    ]);
    expect(
      readings.get("playwright.pencil-button.config.ts").fromAVariable,
    ).toEqual(["PencilButton/Fixture/server.js"]);
    expect(
      readings.get("playwright.pencil-button.config.ts").defaultPorts,
    ).toEqual([
      {
        port: "4208",
        server: "PencilButton/Fixture/server.js",
        fromAVariable: true,
      },
    ]);
    // The page's port and the recorded site's, each with its default.
    expect(readings.get(SESSION_REPLAY_CONFIG).defaultPorts).toEqual([
      { port: "4212", server: SESSION_REPLAY_SERVER, fromAVariable: true },
      { port: "4215", server: SESSION_REPLAY_SERVER, fromAVariable: true },
    ]);
    expect(readings.get(SESSION_REPLAY_CONFIG).testDirectory).toBe(
      path.join(E2E_DIR, "SessionReplay"),
    );
    expect(
      [...readings.values()].filter((reading) => {
        return reading.fromAVariable.length > 0;
      }).length,
    ).toBeGreaterThan(100);
  });

  test("each config reads, or hands its fixture server, every port variable the server reads, and writes no port as a number", () => {
    const found = [];

    for (const [name, { problems }] of readings) {
      for (const problem of problems) {
        found.push(
          `packages/E2E/${name}: ${problem}. Read each port variable the server reads in the config, with the server's default, and build baseURL and webServer.url from it (playwright.monitor-overview-ui.config.ts), or hand it to the server in webServer.env (playwright.journeys-ui.config.ts).`,
        );
      }
    }

    expect(found).toEqual([]);
  });

  test("no spec writes its fixture server's default port, but reads it as the config does or from baseURL", () => {
    const found = writtenInSpecs
      .filter((entry) => {
        return !SPECS_THAT_ONLY_QUOTE_A_PORT[entry.spec];
      })
      .map((entry) => {
        return `packages/E2E/${entry.spec}:${entry.line} writes ${entry.port}, the default port of ${entry.server}. Read the port as packages/E2E/${entry.config} does, with that default, or from baseURL.`;
      });

    expect(found).toEqual([]);
  });

  test("the specs that quote a port as data still exist, still quote one, and say why", () => {
    for (const [spec, why] of Object.entries(SPECS_THAT_ONLY_QUOTE_A_PORT)) {
      expect(why.length).toBeGreaterThan(20);
      expect({
        spec,
        quotesAPort: writtenInSpecs.some((entry) => {
          return entry.spec === spec;
        }),
      }).toEqual({ spec, quotesAPort: true });
    }
  });

  test("the configs whose fixture server listens on a fixed port still exist, still read no port variable, and say why", () => {
    const found = [];

    for (const [name, { fixedPort }] of readings) {
      if (fixedPort.length > 0 && !FIXTURE_ON_A_FIXED_PORT[name]) {
        found.push(
          `packages/E2E/${name}: ${fixedPort.join(" and ")} reads no port variable this can see. Read its port from one, as MonitorOverview/Fixture/server.js does, and the config with it; or list the config in FIXTURE_ON_A_FIXED_PORT, saying why.`,
        );
      }
    }

    for (const [name, why] of Object.entries(FIXTURE_ON_A_FIXED_PORT)) {
      expect(why.length).toBeGreaterThan(20);

      if (!readings.has(name)) {
        found.push(`${name} is gone: take it off FIXTURE_ON_A_FIXED_PORT`);
      } else if (readings.get(name).fixedPort.length === 0) {
        found.push(
          `${name}'s fixture server reads its port from a variable now: take it off FIXTURE_ON_A_FIXED_PORT`,
        );
      }
    }

    expect(found).toEqual([]);
  });
});

describe("no two fixture servers listen on one port by default", () => {
  const readingWith = (...ports) => {
    return {
      defaultPorts: ports.map(([port, server]) => {
        return { port, server, fromAVariable: true };
      }),
    };
  };

  test("the reader names a port two fixture servers default to, but not one that several suites run one server on", () => {
    expect(
      sharedDefaultPortsIn(
        new Map([
          ["playwright.a-ui.config.ts", readingWith(["4223", "A/server.js"])],
          [
            "playwright.b-ui.config.ts",
            readingWith(["4223", "B/server.js"], ["4224", "B/server.js"]),
          ],
          ["playwright.c-ui.config.ts", readingWith(["4224", "B/server.js"])],
          [
            "playwright.d-ui.config.ts",
            readingWith(["4225", "D/server.js"], ["4223", "D/server.js"]),
          ],
        ]),
      ),
    ).toEqual([
      "4223: A/server.js (playwright.a-ui.config.ts) and B/server.js (playwright.b-ui.config.ts) and D/server.js (playwright.d-ui.config.ts)",
    ]);
  });

  test("the ports read are every config's, a recorded site's among them, and the Security Operations suites share theirs", () => {
    const suitesOn = (port) => {
      return [...readings]
        .filter(([, reading]) => {
          return reading.defaultPorts.some((entry) => {
            return entry.port === port;
          });
        })
        .map(([name]) => {
          return name;
        });
    };

    expect(suitesOn("4215")).toEqual([SESSION_REPLAY_CONFIG]);
    expect(suitesOn("4234")).toEqual([
      "playwright.security-cases-detections-ui.config.ts",
      "playwright.security-hunts-ui.config.ts",
      "playwright.security-operations-ui.config.ts",
    ]);
    expect(
      new Set(
        [...readings.values()].flatMap((reading) => {
          return reading.defaultPorts.map((entry) => {
            return entry.port;
          });
        }),
      ).size,
    ).toBeGreaterThan(100);
  });

  test("each fixture server has its default ports to itself (#13637)", () => {
    expect(
      sharedDefaultPortsIn(readings).map((shared) => {
        return `${shared}. A suite run beside another on one machine fails to start, or quietly tests the other's fixture: give one of them a port nothing else uses, in its config, its fixture server and any spec or README that names the default.`;
      }),
    ).toEqual([]);
  });
});
