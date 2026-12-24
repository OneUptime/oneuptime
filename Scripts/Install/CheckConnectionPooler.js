// Before Compose replaces the release that runs, npm start asks the one it
// is about to start whether it can use the PostgreSQL DATABASE_HOST names.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { stop } = require("./StartOutput");

/*
 * WHY
 *
 * OneUptime prepares its statements under names. A connection pooler that
 * hands out PostgreSQL's connections by transaction and does not keep them
 * - PgBouncer before 1.21, or with max_prepared_statements at 0 - loses
 * them, and the Rust server cannot start behind one, where the Node.js
 * release before it ran (#17259).
 *
 * So with a PostgreSQL that is not Compose's own, and while OneUptime runs,
 * a one-off container of the new app image asks (oneuptime migrate
 * --check-connection), and npm start stops before anything is replaced when
 * that is the answer. Any other answer is passed over: a PostgreSQL that is
 * away, or an image that does not know the question. The server waits for
 * the first as it starts, and says so.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";

// Compose's own PostgreSQL, and its own PgBouncer, which keeps the statements.
const BUNDLED_HOSTS = ["postgres", "pgbouncer"];

const CHECK_COMMAND = [
  "compose",
  "run",
  "--rm",
  "--no-deps",
  "-T",
  "app",
  "migrate",
  "--check-connection",
];

// What the server says of such a pooler (rust/crates/ou-db-pg/src/pooler.rs).
const LOST_STATEMENTS = "does not keep prepared statements";

const DOCKER_TIMEOUT_MS = 2 * 60 * 1000;

const defaultRunCommand = (command, args, options) => {
  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: DOCKER_TIMEOUT_MS,
  });
};

const settingsOf = (cwd, fileSystem) => {
  try {
    return readSettings(
      fileSystem.readFileSync(path.join(cwd, CONFIG_FILE), "utf8"),
    );
  } catch (_error) {
    return new Map();
  }
};

/*
 * Whether npm start goes on: false once it said what to set. `options`
 * replaces the folder, the environment, the file system, the output and the
 * commands, for the tests.
 */
const checkConnectionPooler = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const log = given.log || console.log;
  const runCommand = given.runCommand || defaultRunCommand;
  const composeEnv = composeEnvOf(
    env,
    settingsOf(cwd, fileSystem),
    cwd,
    fileSystem,
  );
  const host = String(composeEnv.DATABASE_HOST || "").trim();

  if (!host || BUNDLED_HOSTS.indexOf(host.toLowerCase()) !== -1) {
    return true;
  }

  const run = (args) => {
    return runCommand("docker", args, { cwd: cwd, env: composeEnv });
  };
  const running = run(["compose", "ps", "--quiet", "app"]);

  if (running.error || running.status !== 0 || !running.stdout.trim()) {
    return true;
  }

  const asked = run(CHECK_COMMAND);

  if (`${asked.stdout}\n${asked.stderr}`.indexOf(LOST_STATEMENTS) === -1) {
    return true;
  }

  const port = String(composeEnv.DATABASE_PORT || "").trim() || "5432";

  log(
    stop(
      `The connection pooler at ${host}:${port} (DATABASE_HOST in ${CONFIG_FILE}) does not keep prepared statements, so this release cannot start behind it. Set max_prepared_statements to 200 in PgBouncer (1.21 or later), or point DATABASE_HOST and DATABASE_PORT at PostgreSQL itself, then run npm start. The release that runs was left running.`,
    ),
  );

  return false;
};

/*
 * Run as a script (`node ./Scripts/Install/CheckConnectionPooler.js` from the
 * repository root) by npm start, before Compose starts OneUptime. Requiring
 * it, as the tests do, only exports the functions.
 */
if (require.main === module) {
  process.exitCode = checkConnectionPooler() ? 0 : 1;
}

module.exports = {
  BUNDLED_HOSTS,
  CHECK_COMMAND,
  LOST_STATEMENTS,
  checkConnectionPooler,
};
