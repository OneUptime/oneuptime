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
 * A fixture server that reads no port variable listens on a port written
 * into it, and its config names the same number. Those configs are listed
 * below, so that a server which reads its port in a way this cannot see is
 * not passed unread. The list only holds configs that still exist and whose
 * fixture server still reads no port variable.
 *
 * Session Replay's fixture serves the recorded site on a second port, which
 * its config hands the server but does not wait on, so Scripts/RunUiSuites.js
 * (which keeps two suites off one port by the ports their configs wait on)
 * cannot keep another suite off it. It was 4213, SLO burn rate's port, so the
 * two could not run at once on one machine (#13637); now it is a port no
 * other suite's config or fixture server names.
 */

const fs = require("fs");
const path = require("path");
const ts = require("typescript");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const E2E_DIR = path.join(REPO_ROOT, "packages", "E2E");

const FIXTURE_ON_A_FIXED_PORT = {
  "playwright.alerts.config.ts":
    "Alerts/server.js listens on 4211, written into it, and the config names 4211",
  "playwright.pencil-button.config.ts":
    "PencilButton/Fixture/server.js listens on 4208, written into it, and the config names 4208",
};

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
const RECORDED_SITE_PORT = "SESSION_REPLAY_ASSET_PORT";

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

// The variables a webServer hands its command in its env.
function handedVariablesOf(webServer) {
  const env = propertyOf(webServer, "env");
  const names = new Set();

  if (env && ts.isObjectLiteralExpression(env)) {
    for (const property of env.properties) {
      if (
        (ts.isPropertyAssignment(property) ||
          ts.isShorthandPropertyAssignment(property)) &&
        (ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))
      ) {
        names.add(property.name.text);
      }
    }
  }

  return names;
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

/*
 * How a config finds the ports of the fixture servers it runs: what is
 * wrong with it, as sentences; the fixture servers whose port comes from a
 * variable; and those that read no port variable (paths relative to
 * packages/E2E). readFile(absolutePath) gives a server's source, or null
 * when there is none.
 */
function portsOf(file, source, readFile = readIfThere) {
  const sourceFile = parse(file, source);
  const config = configObjectOf(sourceFile);
  const reading = { problems: [], fromAVariable: [], fixedPort: [] };

  if (!config) {
    reading.problems.push("no defineConfig({ ... }) to read");
    return reading;
  }

  const read = portVariablesReadIn(sourceFile);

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

    if (listensOn.size === 0) {
      reading.fixedPort.push(server);
      continue;
    }

    reading.fromAVariable.push(server);

    const handed = handedVariablesOf(webServer);

    for (const [variable, serverDefault] of listensOn) {
      if (!read.has(variable) && !handed.has(variable)) {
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
 * The ports a config or a fixture server names: the defaults of the port
 * variables it reads, and the ports of the loopback URLs it writes out.
 */
function portsNamedIn(file, source) {
  const ports = new Set(
    [...portVariablesReadIn(parse(file, source)).values()].filter(
      (fallback) => {
        return fallback !== null;
      },
    ),
  );

  for (const match of source.matchAll(LOOPBACK_URL_PORT)) {
    ports.add(match[1]);
  }

  return ports;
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
    });
  });

  test("reads a config that is not one as such", () => {
    expect(portsOf("a.ts", "export default {};").problems).toEqual([
      "no defineConfig({ ... }) to read",
    ]);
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

describe("Session Replay's recorded site", () => {
  test("the reader names the ports a file gives its port variables and writes in loopback URLs, and no other number", () => {
    expect([
      ...portsNamedIn(
        "a.ts",
        [
          'const port: string = process.env["SUITE_FIXTURE_PORT"] || "4223";',
          "const other = Number(process.env.OTHER_PORT ?? 4224);",
          'const pinned = "http://127.0.0.1:4225/dashboard";',
          'const site = "http://localhost:4226";',
          "const timeout = 4227;",
          'const unrelated = "https://example.com:4228";',
        ].join("\n"),
      ),
    ]).toEqual(["4223", "4224", "4225", "4226"]);
  });

  test("is on a port no other suite's config or fixture server names, since its config does not wait on it (#13637)", () => {
    const server = path.join(E2E_DIR, SESSION_REPLAY_SERVER);
    const sitePort = portVariablesReadIn(
      parse(server, fs.readFileSync(server, "utf8")),
    ).get(RECORDED_SITE_PORT);
    const replay = readings.get(SESSION_REPLAY_CONFIG);

    expect(sitePort).toMatch(PORT_NUMBER);
    // The suite's config hands the server the site's port (checked above).
    expect(replay.fromAVariable).toEqual([SESSION_REPLAY_SERVER]);

    const namedElsewhere = [];

    for (const [name, reading] of readings) {
      if (name === SESSION_REPLAY_CONFIG) {
        continue;
      }

      for (const file of [
        name,
        ...reading.fromAVariable,
        ...reading.fixedPort,
      ]) {
        const absolute = path.join(E2E_DIR, file);

        if (
          portsNamedIn(absolute, fs.readFileSync(absolute, "utf8")).has(
            sitePort,
          )
        ) {
          namedElsewhere.push(
            `packages/E2E/${file} (${name}) names ${sitePort}, the port ${SESSION_REPLAY_SERVER} serves the recorded site on (${RECORDED_SITE_PORT}): move one of them to a port nothing else names`,
          );
        }
      }
    }

    expect(namedElsewhere).toEqual([]);
  });
});
