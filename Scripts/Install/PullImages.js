// The pull of a new release's images, for npm run update, npm run rollback
// and npm run upgrade: npm start's checks for it, before anything changes,
// and the pull itself, which says where things stand when it fails.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { warn, stop } = require("./StartOutput");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { daemonProxyFindings } = require("./OutboundProxyPreflight");
const { imageRegistryFindings } = require("./ImageRegistry");
const { SKIP_SETTING, isTruthy } = require("./Preflight");
const { hasRoomToPull } = require("./OldImages");

/*
 * WHY (#13109)
 *
 * npm run update was a chain in package.json: Update.js, then
 * `docker compose pull`, then npm start. By the time the pull ran, Update.js
 * had moved the checkout to the new release and added config.example.env's
 * new settings to config.env, while the release before still ran. A pull
 * that failed - Docker Hub's pull limit, no route to the registry, a
 * registry that wants a login, a full disk - ended the update with Docker's
 * words and npm's error lines alone: nothing said that the files and
 * config.env were the new release's now, that the old release still ran,
 * or what to run next. npm run rollback, the same chain after Rollback.js,
 * ended the same way; with ONEUPTIME_ROLLBACK_RESTORE, restore.sh --rollback
 * had stopped OneUptime by then, and it stayed stopped. Nor did the checks
 * that explain the usual causes run first: npm start's (Preflight.js) warn
 * of a Docker daemon without the proxy this server sends through, and stop
 * at an IMAGE_REGISTRY Docker Compose refuses ("invalid reference format"),
 * but the pull came before npm start.
 *
 * So Update.js pulls, as Upgrade.js always has, with what is here:
 *
 *   - checkBeforePull, before anything changes: npm start's own checks of
 *     what a pull needs - the Docker daemon's proxy
 *     (OutboundProxyPreflight.js) and IMAGE_REGISTRY (ImageRegistry.js) -
 *     naming the command the person ran as the one to run again. A warning
 *     is said and the update goes on; an IMAGE_REGISTRY no image's name can
 *     start with stops it with nothing changed, as it would stop npm start.
 *     ONEUPTIME_SKIP_PREFLIGHT, which skips npm start's checks, skips these.
 *   - pullImages, once the checkout and config.env have moved: another look
 *     at the disk, which the backup may have filled since the first
 *     (OldImages.js), then the pull, through WithConfig.sh, with Docker's
 *     output on the terminal. When it
 *     fails, a ✗ line says where things stand once Docker has said why
 *     (pullFailedLines), and what to run once Docker can pull: the same
 *     command again; or npm start, where restore.sh has stopped OneUptime
 *     on a backup, or the release gone back to is older than the command.
 *     npm run upgrade says it in the same words, for the same pull.
 *
 * A release bundle (ONEUPTIME_UPDATE_BUNDLE) pulls nothing: Update.js
 * loaded its images into Docker before the checkout moved.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";

const PULL_COMMAND = [
  "./Scripts/Install/WithConfig.sh",
  "docker",
  "compose",
  "pull",
];

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// A command, on the terminal: its output is the update's.
const runOnTerminal = (command, args, options) => {
  return spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env,
    stdio: "inherit",
  });
};

/*
 * npm start's checks of what the pull will need, run by Update.js before
 * anything changes, and said as npm start says them. Returns false when
 * one would certainly stop the pull, once its ✗ line and what to do have
 * been said. Options: cwd, env, log, fileSystem, command (what the person
 * ran), and runCommand (spawnSync's signature, its output read) for
 * docker info.
 */
const checkBeforePull = (options) => {
  const cwd = options.cwd;
  const env = options.env || {};
  const log = options.log;
  const fileSystem = options.fileSystem || fs;
  let settings;

  try {
    settings = readSettings(
      fileSystem.readFileSync(path.join(cwd, CONFIG_FILE), "utf8"),
    );
  } catch (_error) {
    // No config.env yet: Docker Hub, and the shell's proxy alone.
    settings = new Map();
  }

  // Skipped as npm start skips them: for this run, or in config.env for every one.
  if (isTruthy(env[SKIP_SETTING]) || isTruthy(settings.get(SKIP_SETTING))) {
    return true;
  }

  // Docker as the pull reaches it: with config.env's settings, as WithConfig.sh hands them.
  const composeEnv = composeEnvOf(env, settings, cwd, fileSystem);
  const findings = daemonProxyFindings({
    env: env,
    settings: settings,
    runCommand: (command, args) => {
      return options.runCommand(command, args, { cwd: cwd, env: composeEnv });
    },
    command: options.command,
  }).concat(imageRegistryFindings(settings));

  for (const finding of findings) {
    log(
      finding.level === "stop" ? stop(finding.message) : warn(finding.message),
    );
  }

  if (
    !findings.some((finding) => {
      return finding.level === "stop";
    })
  ) {
    return true;
  }

  log(
    `    Nothing was updated or restarted, and the checkout is where it was. Fix what is marked ✗, then run ${options.command} again. To run it without these checks: ${SKIP_SETTING}=true ${options.command}`,
  );
  return false;
};

// What runs, and whose files are here, once the checkout has moved and nothing is pulled.
const standingOf = (options) => {
  const files =
    options.isCheckout === false
      ? "the files in this folder and config.env"
      : "this checkout and config.env";

  return {
    runs:
      options.runs && options.from
        ? `OneUptime ${options.from} still runs as it was`
        : "nothing was started or restarted",
    moved:
      options.from && options.from === options.to
        ? ""
        : `; ${files} are ${options.to || "the new release"}'s now`,
  };
};

// A line's first word.
const capitalized = (text) => {
  return `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
};

/*
 * Where things stand when the images of `to` could not be pulled, and what
 * to run once Docker can pull them: the lines npm run update, npm run
 * rollback and npm run upgrade say, the first marked ✗. Options:
 *
 *   - to: the release pulled; from: the one before, and runs, whether it
 *     still runs;
 *   - command: what the person ran, to run again;
 *   - isCheckout: false for a folder that is no git checkout;
 *   - restored: the backup restore.sh has put in the database's place,
 *     with OneUptime stopped (npm run rollback's ONEUPTIME_ROLLBACK_RESTORE);
 *   - canRunAgain: false when the checkout - a release gone back to - has
 *     no script of `command`, so npm start starts it instead.
 */
const pullFailedLines = (options) => {
  const to = String(options.to || "the new release");
  const images = `${capitalized(to)}'s images`;
  const { runs, moved } = standingOf(options);

  if (options.restored) {
    return [
      stop(`${images} could not be pulled, so ${to} was not started${moved}.`),
      `    The database is the backup ${options.restored} now, and OneUptime is stopped. Once Docker can pull them (it says why above), start ${to} on it: npm start`,
    ];
  }

  const next =
    options.canRunAgain === false
      ? `start ${to} with npm start`
      : `run ${options.command} again`;

  return [
    stop(
      `${images} could not be pulled, so ${runs}${moved}. Once Docker can pull them (it says why above), ${next}.`,
    ),
  ];
};

/*
 * Pulls the images config.env and the compose files name, with Docker's
 * output on the terminal. Returns whether it did; when not, says where
 * things stand (pullFailedLines, whose options it takes too). Options:
 * cwd, env, log, runOnTerminal (spawnSync's signature) for the pull,
 * runCommand (the same, its output read) for the look at the disk, which
 * hasRoomToPull replaces, and isRollback, which goes on without that look:
 * the older release's images may still be here, and a rollback is no time to
 * stop on an estimate.
 */
const pullImages = (options) => {
  const { runs, moved } = standingOf(options);

  if (
    !options.isRollback &&
    !(options.hasRoomToPull || hasRoomToPull)({
      cwd: options.cwd,
      env: options.env,
      log: options.log,
      runCommand: options.runCommand,
      command: options.command,
      stands: `${capitalized(runs)}${moved}.`,
    })
  ) {
    return false;
  }

  const result = (options.runOnTerminal || runOnTerminal)("sh", PULL_COMMAND, {
    cwd: options.cwd,
    env: options.env,
  });

  if (succeeded(result)) {
    return true;
  }

  // Docker said nothing: the pull did not run at all.
  if (result && result.error) {
    options.log(
      warn(
        `sh ${PULL_COMMAND.join(" ")} did not run: ${result.error.message || result.error}`,
      ),
    );
  }

  for (const line of pullFailedLines(options)) {
    options.log(line);
  }

  return false;
};

module.exports = {
  PULL_COMMAND,
  runOnTerminal,
  checkBeforePull,
  pullFailedLines,
  pullImages,
};
