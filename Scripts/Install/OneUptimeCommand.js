/*
 * The words of ./oneuptime (#12840), the one command an operator runs
 * OneUptime's everyday operations with on Docker Compose.
 *
 * WHY
 *
 * The doctor, `npm run config` and the other install scripts name npm
 * commands in what they say: "npm start", "npm run logs -- app".
 * npm 11 warns that a flag it does not know, such as --services, will stop
 * working, and then `npm run logs --services=app` prints every service's
 * log. A server should not need npm to read a log at all. Run by
 * ./oneuptime, which says so in ONEUPTIME_COMMAND, they name its commands
 * instead: "./oneuptime start", "./oneuptime logs app". Run by npm, they
 * say what they always said, so `npm run doctor` keeps its output.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// Set by ./oneuptime to how it is run: "./oneuptime".
const COMMAND_ENV = "ONEUPTIME_COMMAND";

/*
 * The npm scripts ./oneuptime runs by the same name, with the same
 * arguments: the operator's. Maintainers' scripts and the host-wide ones
 * are not among them.
 */
const OPERATOR_SCRIPTS = [
  "adopt-encryption-secret",
  "backup",
  "cleanup",
  "config",
  "doctor",
  "exec",
  "export-helm-values",
  "finish-setup",
  "follow-logs",
  "logs",
  "ps",
  "pull",
  "restore",
  "rollback",
  "rotate-encryption-secret",
  "run-probes",
  "save-logs",
  "start",
  "stop",
  "uninstall",
  "update",
  "upgrade",
  "upgrade-postgres",
  "write-logs",
];

// Kept for an older server's text that still names --services=.
const SERVICES_PATTERN =
  /\bnpm run (logs|follow-logs|save-logs|write-logs) --services=([A-Za-z0-9_-]+(?:,[A-Za-z0-9_-]+)*)/g;

// "npm run doctor", "npm run logs -- app", and the "--" before arguments, which ./oneuptime does not need.
const SCRIPT_PATTERN = /\bnpm run ([a-z][a-z0-9-]*)(?: --(?= ))?/g;

// How ./oneuptime is run, when it runs this: null when npm does.
const commandOf = (env) => {
  const command = env && env[COMMAND_ENV];

  return typeof command === "string" && /^[A-Za-z0-9_./-]+$/.test(command)
    ? command
    : null;
};

/*
 * Pure: text with each npm command of an operator's said as the command
 * runs it: "npm run logs -- app" (and an older server's
 * "npm run logs --services=app") as "./oneuptime logs app", "npm
 * run doctor -- --fix" as "./oneuptime doctor --fix", "npm start" as
 * "./oneuptime start". The text as it is without a command.
 */
const operatorWordsOf = (text, command) => {
  if (!command || typeof text !== "string") {
    return text;
  }

  return text
    .replace(SERVICES_PATTERN, (_all, name, services) => {
      return `${command} ${name} ${services.split(",").join(" ")}`;
    })
    .replace(SCRIPT_PATTERN, (all, name) => {
      return OPERATOR_SCRIPTS.indexOf(name) === -1 ? all : `${command} ${name}`;
    })
    .replace(/\bnpm (start|stop)\b/g, `${command} $1`);
};

/*
 * A log function that says what it is given in the words of the command
 * that runs it (env's ONEUPTIME_COMMAND), or log itself when npm runs it.
 */
const operatorLogOf = (log, env) => {
  const command = commandOf(env);

  if (!command) {
    return log;
  }

  return function () {
    return log.apply(
      null,
      Array.prototype.slice.call(arguments).map((said) => {
        return operatorWordsOf(said, command);
      }),
    );
  };
};

module.exports = {
  COMMAND_ENV,
  OPERATOR_SCRIPTS,
  commandOf,
  operatorWordsOf,
  operatorLogOf,
};
