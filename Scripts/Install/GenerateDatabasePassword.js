// Gives a new Docker Compose install a random DATABASE_PASSWORD and
// ENCRYPTION_SECRET before PostgreSQL creates its database, in place of the
// placeholders from config.example.env.

const crypto = require("crypto");
const fs = require("fs");
const { spawnSync } = require("child_process");
const { ok, warn, stop, listed } = require("./StartOutput");
/*
 * config.env's settings and the KEY of a line, as every step of npm start
 * reads them, and as WithConfig.sh hands them to Compose.
 */
const {
  assignedKeyOf,
  isConfigValueUnused,
  readSettings,
} = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./ComposeFiles");
const { writeFileAtomically } = require("./WriteConfig");

/*
 * WHY
 *
 * config.example.env ships DATABASE_PASSWORD as a placeholder
 * ("please-change-this-to-random-value") that is public in this repository,
 * and the README's quick start copies that file. The bundled PostgreSQL takes
 * POSTGRES_PASSWORD (DATABASE_PASSWORD, docker-compose.base.yml) only when it
 * creates its database, so whatever DATABASE_PASSWORD holds at the first start
 * stays the password of its superuser.
 *
 * So `npm start` runs this first: it is the first command of the start
 * script in package.json, and `npm run update` ends with `npm run start`. It
 * is part of that script rather than a prestart hook because npm skips pre-
 * and post-scripts when ignore-scripts is set, as many hardened servers do.
 * A DATABASE_PASSWORD still at a placeholder gets a random value, but only
 * while the bundled PostgreSQL has not created its database yet. Once it has,
 * the database keeps the password it was created with and changing
 * config.env alone would lock OneUptime out of it, so this then only says how
 * to change both.
 *
 * ENCRYPTION_SECRET is the same kind of setting: everything OneUptime
 * encrypts in the database (integration tokens, SMTP passwords, calendar feed
 * tokens) is encrypted with it, so a new value makes what was encrypted with
 * the old one unreadable. It too can be given a random value safely only
 * before PostgreSQL has created its database - nothing can have been
 * encrypted with it yet - and only then is it: on a new install, with the
 * same check. Until this did so, a newcomer had to run the README's sed
 * loop (GNU sed only) to replace it, and an install that skipped the loop
 * ran on a key that is public in this repository. Once the database exists
 * it is left as it is, and nothing is said here: the App says it at every
 * start (EnvironmentConfig.EncryptionSecretWarning), and changing it is no
 * longer a fix.
 *
 * HOW IT TELLS (#12850)
 *
 * First without the PostgreSQL image: Compose names the volume the bundled
 * PostgreSQL keeps its data in (`docker compose config`, which reads only
 * the compose files, with config.env's project, COMPOSE_FILE and any
 * override), and Docker says whether that volume exists. No volume, no
 * database: both settings get their values at once, with no image pulled
 * and no registry reached. Only when the volume exists does the step run
 * the image to look for PG_VERSION in it, as the image's own entrypoint
 * does. That run may pull the image, and a slow or failing registry could
 * leave the answer unknown.
 *
 * A check that cannot tell changes nothing in config.env. When a
 * placeholder is left for the bundled PostgreSQL, the step stops npm start
 * before Compose creates anything: starting would create PostgreSQL with
 * the public password and encrypt with the public key, and neither is
 * undone by changing config.env afterwards. ONEUPTIME_ALLOW_PLACEHOLDER_SECRETS
 * =true in the environment starts anyway, with the warning. Every other
 * outcome, and a fault of the step's own, lets the start go on.
 */

const SETTING = "DATABASE_PASSWORD";
const HOST_SETTING = "DATABASE_HOST";
const ENCRYPTION_SECRET_SETTING = "ENCRYPTION_SECRET";

// The compose service that runs the bundled PostgreSQL (docker-compose.yml),
// which is also the DATABASE_HOST config.example.env ships.
const BUNDLED_DATABASE_SERVICE = "postgres";

/*
 * A value this repository ships: "secret", which OneUptime's code once fell
 * back to, or anything holding the placeholder text config.example.env uses.
 * The same rule as the other shipped secrets. An empty value is left alone:
 * an operator who blanked it meant to.
 */
const SHIPPED_FALLBACK = "secret";
const PLACEHOLDER_MARK = "please-change-this";

const DATABASE_STATE = Object.freeze({
  CREATED: "created",
  NOT_CREATED: "not-created",
  UNKNOWN: "unknown",
});

// The page that shows how to change the password of a database that exists.
const CHANGE_PASSWORD_DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#change-the-database-password";

/*
 * Asks the bundled PostgreSQL's own data directory, through Compose, whether
 * a database is there: a non-empty PG_VERSION is the test the postgres
 * image's entrypoint makes before it creates one, and with it skips
 * POSTGRES_PASSWORD. Compose resolves the project, its volume and any
 * override files exactly as `npm start` does, and `run` publishes no port and
 * starts no other service.
 */
const DATABASE_STATE_MARK = "oneuptime-database:";
const DATABASE_STATE_SCRIPT =
  'if [ -s "$PGDATA/PG_VERSION" ]; then echo oneuptime-database:created; ' +
  "else echo oneuptime-database:not-created; fi";
const DATABASE_STATE_COMMAND = [
  "compose",
  "run",
  "--rm",
  "--no-deps",
  "-T",
  "--entrypoint",
  "sh",
  BUNDLED_DATABASE_SERVICE,
  "-c",
  DATABASE_STATE_SCRIPT,
];

// A first start may pull the PostgreSQL image here.
const DATABASE_STATE_TIMEOUT_MS = 10 * 60 * 1000;

/*
 * The checks that come before it, which pull nothing: Compose reads its
 * files, and Docker lists a volume.
 */
const COMPOSE_CONFIG_COMMAND = ["compose", "config", "--format", "json"];
const QUICK_DOCKER_TIMEOUT_MS = 60 * 1000;
// Compose prints every setting of every service: room for all of them.
const COMPOSE_CONFIG_MAX_BUFFER_BYTES = 64 * 1024 * 1024;

// Where the postgres image keeps its data, unless PGDATA says otherwise.
const POSTGRES_DATA_DIRECTORY = "/var/lib/postgresql/data";

const VOLUME_STATE = Object.freeze({
  PRESENT: "present",
  ABSENT: "absent",
  UNKNOWN: "unknown",
});

// Docker matches part of a name: the answer is read for the name itself.
const volumeListCommand = (name) => {
  return ["volume", "ls", "--quiet", "--filter", `name=${name}`];
};

/*
 * Starts OneUptime anyway when the check could not tell and a placeholder is
 * left, as the stop's message says: set in the environment of npm start.
 */
const ALLOW_PLACEHOLDER_SECRETS_SETTING = "ONEUPTIME_ALLOW_PLACEHOLDER_SECRETS";

const isTruthy = (value) => {
  const text = String(value || "")
    .trim()
    .toLowerCase();

  return text === "true" || text === "1" || text === "yes";
};

// The value of a KEY=value line, without surrounding whitespace or quotes.
const unquotedValueOf = (line) => {
  const value = line.slice(line.indexOf("=") + 1).trim();

  if (
    value.length >= 2 &&
    (value[0] === '"' || value[0] === "'") &&
    value[value.length - 1] === value[0]
  ) {
    return value.slice(1, -1).trim();
  }

  return value;
};

const isShippedValue = (value) => {
  if (typeof value !== "string") {
    return false;
  }

  const trimmed = value.trim();

  return trimmed === SHIPPED_FALLBACK || trimmed.includes(PLACEHOLDER_MARK);
};

// 256 bits from the CSPRNG as 64 hex characters: safe unquoted in config.env,
// in the postgresql:// URL backup.sh builds, and in a sed replacement.
const generatePassword = () => {
  return crypto.randomBytes(32).toString("hex");
};

/*
 * Pure: config.env's contents in, the contents with every `setting` line
 * that holds a shipped value set to `value` out. Every other line, and each
 * line's ending, comes back exactly as it was, so a second run changes
 * nothing.
 */
const replaceShippedValue = (contents, setting, value) => {
  let replaced = false;

  const lines = contents.split("\n").map((line) => {
    if (assignedKeyOf(line) !== setting) {
      return line;
    }

    const lineEnding = line.endsWith("\r") ? "\r" : "";
    const body = lineEnding ? line.slice(0, -1) : line;

    if (!isShippedValue(unquotedValueOf(body))) {
      return line;
    }

    replaced = true;
    return `${body.slice(0, body.indexOf("=") + 1)}${value}${lineEnding}`;
  });

  return { contents: lines.join("\n"), replaced };
};

// The same, for DATABASE_PASSWORD.
const replaceDatabasePassword = (contents, password) => {
  return replaceShippedValue(contents, SETTING, password);
};

/*
 * Pure: what to do, from config.env's settings and (only asked for when it
 * matters) the state of the bundled database.
 *
 *   "nothing"          the password is not a shipped value.
 *   "generate"         a shipped value, the bundled PostgreSQL, no database
 *                      yet: give it a random value now.
 *   "warn-created"     a shipped value the bundled database was created with.
 *   "warn-external"    a shipped value for a database OneUptime does not run.
 *   "warn-unknown"     a shipped value, and the check could not tell.
 */
const decide = (settings, databaseState) => {
  if (!isShippedValue(settings.get(SETTING))) {
    return "nothing";
  }

  if ((settings.get(HOST_SETTING) || "").trim() !== BUNDLED_DATABASE_SERVICE) {
    return "warn-external";
  }

  if (databaseState === DATABASE_STATE.NOT_CREATED) {
    return "generate";
  }

  if (databaseState === DATABASE_STATE.CREATED) {
    return "warn-created";
  }

  return "warn-unknown";
};

/*
 * Whether config.env's ENCRYPTION_SECRET is a shipped value OneUptime would
 * use: not when ENCRYPTION_SECRET_FILE names a file, whose key OneUptime
 * uses instead (#12881).
 */
const isEncryptionSecretShipped = (settings) => {
  return (
    isShippedValue(settings.get(ENCRYPTION_SECRET_SETTING)) &&
    !isConfigValueUnused(settings, ENCRYPTION_SECRET_SETTING)
  );
};

/*
 * Pure: whether ENCRYPTION_SECRET gets a random value - "generate" - or is
 * left as it is - "nothing": a shipped value, the bundled PostgreSQL, and no
 * database yet, so nothing can have been encrypted with it.
 */
const decideEncryptionSecret = (settings, databaseState) => {
  if (
    isEncryptionSecretShipped(settings) &&
    (settings.get(HOST_SETTING) || "").trim() === BUNDLED_DATABASE_SERVICE &&
    databaseState === DATABASE_STATE.NOT_CREATED
  ) {
    return "generate";
  }

  return "nothing";
};

const needsDatabaseState = (settings) => {
  return (
    (isShippedValue(settings.get(SETTING)) ||
      isEncryptionSecretShipped(settings)) &&
    (settings.get(HOST_SETTING) || "").trim() === BUNDLED_DATABASE_SERVICE
  );
};

// The settings, of the two, that still hold a shipped value.
const placeholdersLeft = (settings) => {
  return [SETTING, ENCRYPTION_SECRET_SETTING].filter((name) => {
    return isShippedValue(settings.get(name));
  });
};

/*
 * Pure: whether npm start goes on - "start" - or stops before Compose
 * creates anything - "stop": the bundled PostgreSQL, a placeholder in either
 * setting, a check that could not tell whether the database exists, and no
 * ONEUPTIME_ALLOW_PLACEHOLDER_SECRETS in `env`.
 */
const decideStart = (settings, databaseState, env) => {
  if (
    needsDatabaseState(settings) &&
    databaseState !== DATABASE_STATE.CREATED &&
    databaseState !== DATABASE_STATE.NOT_CREATED &&
    !isTruthy((env || {})[ALLOW_PLACEHOLDER_SECRETS_SETTING])
  ) {
    return "stop";
  }

  return "start";
};

/*
 * Pure: the name of the volume the bundled PostgreSQL keeps its data in,
 * from `docker compose config --format json`: the named volume mounted at
 * its data directory (PGDATA, or the image's default), under the name
 * Compose gives it. null when the data is somewhere else - a folder of the
 * server, an anonymous volume - or the config does not say.
 */
const dataVolumeOf = (config) => {
  const service =
    config && config.services && config.services[BUNDLED_DATABASE_SERVICE];

  if (!service || !Array.isArray(service.volumes)) {
    return null;
  }

  const environment = service.environment || {};
  const dataDirectory =
    typeof environment.PGDATA === "string" && environment.PGDATA.trim()
      ? environment.PGDATA.trim().replace(/\/+$/, "")
      : POSTGRES_DATA_DIRECTORY;
  // The mount the data directory is in: the deepest one that holds it.
  const mount = service.volumes
    .filter((candidate) => {
      const target = String((candidate && candidate.target) || "").replace(
        /\/+$/,
        "",
      );

      return (
        target !== "" &&
        (dataDirectory === target || dataDirectory.startsWith(`${target}/`))
      );
    })
    .sort((a, b) => {
      return String(b.target).length - String(a.target).length;
    })[0];

  if (!mount || mount.type !== "volume" || !mount.source) {
    return null;
  }

  const volume = (config.volumes || {})[mount.source];

  if (volume && typeof volume.name === "string" && volume.name.trim()) {
    return volume.name.trim();
  }

  return null;
};

// Pure: whether `docker volume ls` listed the volume, from what it printed.
const parseVolumeList = (result, name) => {
  if (!result || result.error || result.status !== 0) {
    return VOLUME_STATE.UNKNOWN;
  }

  const volumes = String(result.stdout || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    });

  return volumes.includes(name) ? VOLUME_STATE.PRESENT : VOLUME_STATE.ABSENT;
};

// The state of the bundled database, from what the check printed.
const parseDatabaseState = (result) => {
  if (!result || result.error || result.status !== 0) {
    return DATABASE_STATE.UNKNOWN;
  }

  const answer = String(result.stdout || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .find((line) => {
      return line.startsWith(DATABASE_STATE_MARK);
    });

  if (answer === `${DATABASE_STATE_MARK}${DATABASE_STATE.CREATED}`) {
    return DATABASE_STATE.CREATED;
  }

  if (answer === `${DATABASE_STATE_MARK}${DATABASE_STATE.NOT_CREATED}`) {
    return DATABASE_STATE.NOT_CREATED;
  }

  return DATABASE_STATE.UNKNOWN;
};

/*
 * Only the answer is read from stdout. Compose's own progress - pulling the
 * PostgreSQL image on a first start - goes to the terminal as `npm start`
 * would show it. A quick check's warnings are its own business: `quiet`
 * keeps them off the terminal.
 */
const runDockerCommand = (args, options) => {
  return spawnSync("docker", args, {
    cwd: options.cwd,
    env: options.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", options.quiet ? "pipe" : "inherit"],
    timeout: options.timeout || DATABASE_STATE_TIMEOUT_MS,
    maxBuffer: COMPOSE_CONFIG_MAX_BUFFER_BYTES,
  });
};

/*
 * Whether the volume the bundled PostgreSQL keeps its data in exists, asked
 * without its image (see HOW IT TELLS). UNKNOWN when Compose or Docker
 * cannot say, or the data is not in a named volume.
 */
const bundledDatabaseVolumeState = (runDocker, options) => {
  const quick = {
    cwd: options.cwd,
    env: options.env,
    quiet: true,
    timeout: QUICK_DOCKER_TIMEOUT_MS,
  };
  const rendered = runDocker(COMPOSE_CONFIG_COMMAND, quick);

  if (!rendered || rendered.error || rendered.status !== 0) {
    return VOLUME_STATE.UNKNOWN;
  }

  let config;

  try {
    config = JSON.parse(String(rendered.stdout || ""));
  } catch (_error) {
    return VOLUME_STATE.UNKNOWN;
  }

  const name = dataVolumeOf(config);

  if (!name) {
    return VOLUME_STATE.UNKNOWN;
  }

  return parseVolumeList(runDocker(volumeListCommand(name), quick), name);
};

/*
 * Whether the bundled PostgreSQL has created its database. Compose gets
 * config.env's settings the way `npm start` exports them, so it picks the
 * same project (COMPOSE_PROJECT_NAME) and the same volume, and the files
 * WithConfig.sh hands it (ComposeFiles.js): an override that moves
 * PostgreSQL's data to a folder of its own is read here too, even with
 * COMPOSE_FILE set, so this never asks a volume npm start does not use.
 * No volume answers NOT_CREATED without the image; otherwise the image
 * looks in the volume.
 */
const bundledDatabaseState = (settings, options = {}) => {
  const runDocker = options.runDocker || runDockerCommand;
  const env = composeEnvOf(
    Object.assign({}, options.env || process.env, Object.fromEntries(settings)),
    options.cwd || process.cwd(),
  );

  try {
    if (
      bundledDatabaseVolumeState(runDocker, { cwd: options.cwd, env }) ===
      VOLUME_STATE.ABSENT
    ) {
      return DATABASE_STATE.NOT_CREATED;
    }

    return parseDatabaseState(
      runDocker(DATABASE_STATE_COMMAND, { cwd: options.cwd, env }),
    );
  } catch (_error) {
    return DATABASE_STATE.UNKNOWN;
  }
};

/*
 * What a start says, as a line of the list `npm start` prints first
 * (Scripts/Install/StartOutput.js). The new values are never printed.
 */
const MESSAGES = {
  generate: ok(
    `Gave ${SETTING} its own random value in config.env, before PostgreSQL creates its database.`,
  ),
  "warn-created": warn(
    `${SETTING} in config.env is still the placeholder from config.example.env, which is public, ` +
      "and PostgreSQL was created with it. " +
      `PostgreSQL keeps the password it was created with: change it there and in config.env together, as ${CHANGE_PASSWORD_DOCS_URL} shows.`,
  ),
  "warn-external": warn(
    `${SETTING} in config.env is still the placeholder from config.example.env, which is public. ` +
      `Give the database at ${HOST_SETTING} a long random password, and set ${SETTING} to it.`,
  ),
  "warn-unknown": warn(
    `${SETTING} in config.env is still the placeholder from config.example.env, which is public, ` +
      "and Docker could not say whether PostgreSQL has created its database yet, so it was left as it is. " +
      `Before the first start, set ${SETTING} to a long random value; after it, see ${CHANGE_PASSWORD_DOCS_URL}`,
  ),
};

/*
 * What a start says when it stops (decideStart): the check could not tell
 * whether PostgreSQL has created its database, and `names` - DATABASE_PASSWORD,
 * ENCRYPTION_SECRET or both - still hold the public placeholder.
 */
const stopMessage = (names) => {
  const both = names.length > 1;

  return stop(
    `${listed(names)} in config.env ${both ? "are" : "is"} still the placeholder from config.example.env, which is public, ` +
      "and Docker could not say whether PostgreSQL has created its database yet, so OneUptime did not start: " +
      `its first start would keep ${both ? "them" : "it"} for good. ` +
      "Run npm start again once Docker answers (a first start pulls the PostgreSQL image, so check this server reaches its registry), " +
      `or set ${both ? "each" : "it"} to a long random value yourself before the first start (openssl rand -hex 32 makes one). ` +
      `If PostgreSQL already has its database, see ${CHANGE_PASSWORD_DOCS_URL} instead. ` +
      `To start anyway, run ${ALLOW_PLACEHOLDER_SECRETS_SETTING}=true npm start.`,
  );
};

/*
 * What a start says when it gave ENCRYPTION_SECRET a value: with
 * DATABASE_PASSWORD's, or alone (an install whose operator set the
 * password).
 */
const ENCRYPTION_SECRET_MESSAGES = {
  "with-password": ok(
    `Gave ${SETTING} and ${ENCRYPTION_SECRET_SETTING} their own random values in config.env, before PostgreSQL creates its database.`,
  ),
  alone: ok(
    `Gave ${ENCRYPTION_SECRET_SETTING} its own random value in config.env, before OneUptime stores anything encrypted with it.`,
  ),
};

/*
 * Reads ./config.env, and writes it back only to set new values. Returns
 * what it decided for DATABASE_PASSWORD (ENCRYPTION_SECRET follows the same
 * check: decideEncryptionSecret), or "stop" when npm start must not go on
 * (decideStart), which the script turns into its exit status. Every effect
 * is passed in, so tests run it without Docker.
 */
const run = (options = {}) => {
  const cwd = options.cwd || process.cwd();
  const path = `${cwd}/config.env`;
  const log = options.log || console.log;
  const warn = options.warn || console.warn;

  if (!fs.existsSync(path)) {
    return "nothing";
  }

  const contents = fs.readFileSync(path, "utf8");
  const settings = readSettings(contents);
  const databaseState = needsDatabaseState(settings)
    ? bundledDatabaseState(settings, {
        cwd,
        env: options.env,
        runDocker: options.runDocker,
      })
    : DATABASE_STATE.UNKNOWN;

  if (
    decideStart(settings, databaseState, options.env || process.env) === "stop"
  ) {
    warn(stopMessage(placeholdersLeft(settings)));
    return "stop";
  }

  const decision = decide(settings, databaseState);
  const encryptionSecretDecision = decideEncryptionSecret(
    settings,
    databaseState,
  );
  const makeValue = options.generatePassword || generatePassword;
  let updated = contents;

  if (decision === "generate") {
    updated = replaceDatabasePassword(updated, makeValue()).contents;
  }

  if (encryptionSecretDecision === "generate") {
    updated = replaceShippedValue(
      updated,
      ENCRYPTION_SECRET_SETTING,
      makeValue(),
    ).contents;
  }

  if (updated !== contents) {
    writeFileAtomically(path, updated);
  }

  if (decision === "generate") {
    log(
      encryptionSecretDecision === "generate"
        ? ENCRYPTION_SECRET_MESSAGES["with-password"]
        : MESSAGES.generate,
    );
  } else if (encryptionSecretDecision === "generate") {
    log(ENCRYPTION_SECRET_MESSAGES.alone);
  }

  if (decision !== "nothing" && decision !== "generate") {
    warn(MESSAGES[decision]);
  }

  return decision;
};

/*
 * Run as a script (`node ./Scripts/Install/GenerateDatabasePassword.js` from
 * the repository root, by `npm start` before it starts Compose). Requiring
 * it, as the tests do, only exports the functions. It exits 1 only when it
 * decided to stop the start; a fault of its own is said and lets it go on.
 */
if (require.main === module) {
  try {
    if (run() === "stop") {
      process.exitCode = 1;
    }
  } catch (error) {
    console.warn(
      `Could not check ${SETTING} in config.env: ${error && error.message ? error.message : error}`,
    );
  }
}

module.exports = {
  SETTING,
  HOST_SETTING,
  ENCRYPTION_SECRET_SETTING,
  BUNDLED_DATABASE_SERVICE,
  SHIPPED_FALLBACK,
  PLACEHOLDER_MARK,
  DATABASE_STATE,
  DATABASE_STATE_COMMAND,
  DATABASE_STATE_SCRIPT,
  COMPOSE_CONFIG_COMMAND,
  VOLUME_STATE,
  ALLOW_PLACEHOLDER_SECRETS_SETTING,
  CHANGE_PASSWORD_DOCS_URL,
  MESSAGES,
  ENCRYPTION_SECRET_MESSAGES,
  isShippedValue,
  readSettings,
  generatePassword,
  replaceShippedValue,
  replaceDatabasePassword,
  decide,
  decideEncryptionSecret,
  decideStart,
  needsDatabaseState,
  placeholdersLeft,
  dataVolumeOf,
  volumeListCommand,
  parseVolumeList,
  parseDatabaseState,
  bundledDatabaseVolumeState,
  bundledDatabaseState,
  stopMessage,
  run,
};
