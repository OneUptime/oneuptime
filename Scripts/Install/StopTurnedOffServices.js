// Before Compose starts OneUptime, npm start stops and removes the
// containers of the services config.env turns off, such as the global
// Runner the low-RAM overlay turns off: Compose leaves them running.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { renderedComposeConfig } = require("./Preflight");
const { ok, warn, listed } = require("./StartOutput");

/*
 * WHY
 *
 * docker-compose.low-ram.yml turns the bundled global Runner off by putting
 * its service under a profile nothing turns on (full-stack). Turned on for a
 * server that ran the full stack - npm start offers it below 8 GB, and npm
 * run doctor's fix for a container killed for memory names it - it left the
 * global-runner container running: `docker compose up` acts only on the
 * services of the profiles that are on, and --remove-orphans removes only
 * the containers of services the files no longer define. Its restart:
 * always brought it back after a reboot. It held the 1-2 GB of memory the
 * overlay is there to free, on the servers that needed them, and called
 * OneUptime with a Runner the app had deleted (#13069).
 *
 * So before Compose starts anything, npm start stops and removes each
 * container of this install's Compose project whose service the files and
 * profiles config.env names do not start - `docker compose config` leaves
 * out a service whose profiles are all off - as it does for the low-RAM
 * overlay's global Runner, a ClamAV COMPOSE_PROFILES no longer names, or a
 * scale tier taken out of it. Only the containers: their volumes stay, and
 * the service starts again once config.env turns it back on. A one-off
 * container (docker compose run) is left alone.
 *
 * It never stops npm start: when Docker does not say what to remove,
 * nothing is removed, in silence, as Compose says what is wrong as it
 * starts; what it cannot remove, it says. It always exits 0.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";

// The labels Compose gives each container it makes.
const PROJECT_LABEL = "com.docker.compose.project";
const SERVICE_LABEL = "com.docker.compose.service";
const ONE_OFF_LABEL = "com.docker.compose.oneoff";

const DOCKER_TIMEOUT_MS = 60 * 1000;
// Stopping a container waits for its own stop_grace_period.
const STOP_TIMEOUT_MS = 5 * 60 * 1000;

const CONTAINER_ID = /^[0-9a-f]{12,64}$/;

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

const defaultRunCommand = (command, args, options) => {
  const given = options || {};

  return spawnSync(command, args, {
    cwd: given.cwd,
    env: given.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: given.timeout || DOCKER_TIMEOUT_MS,
    maxBuffer: 64 * 1024 * 1024,
  });
};

const linesOf = (text) => {
  return String(text || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
};

// What a command said when it failed, on one line.
const reasonOf = (result) => {
  if (!result) {
    return "no answer";
  }

  if (result.error) {
    return String(result.error.message || result.error);
  }

  return (
    linesOf(result.stderr)[0] ||
    linesOf(result.stdout)[0] ||
    `exit code ${result.status}`
  );
};

// config.env's settings, or none when there is no config.env.
const configSettingsOf = (cwd, fileSystem) => {
  try {
    return readSettings(
      fileSystem.readFileSync(path.join(cwd, CONFIG_FILE), "utf8"),
    );
  } catch (_error) {
    return new Map();
  }
};

/*
 * Pure: the containers of `listed` (docker ps's "<id> <service>" lines for
 * this project) whose service `config` (docker compose config --format
 * json) does not start: [{ id, service }]. None when the config names no
 * service at all, as Compose then could not say what it starts.
 */
const turnedOffContainersOf = (listedLines, config) => {
  const services = (config && config.services) || {};

  if (Object.keys(services).length === 0) {
    return [];
  }

  return listedLines
    .map((line) => {
      const fields = line.split(/\s+/);

      return { id: fields[0], service: fields.slice(1).join(" ") };
    })
    .filter((container) => {
      return (
        CONTAINER_ID.test(container.id) &&
        container.service !== "" &&
        !Object.prototype.hasOwnProperty.call(services, container.service)
      );
    });
};

// The services of `containers`, each once, in order of name.
const servicesOf = (containers) => {
  const names = [];

  for (const container of containers) {
    if (names.indexOf(container.service) === -1) {
      names.push(container.service);
    }
  }

  return names.sort();
};

// "the global-runner container", "the clamav and global-runner containers".
const containersNamed = (containers) => {
  const services = servicesOf(containers);

  return `the ${listed(services)} ${containers.length === 1 ? "container" : "containers"}`;
};

// The line npm start says for the containers it removed.
const describeRemoved = (containers) => {
  const one = containers.length === 1;

  return ok(
    `Stopped and removed ${containersNamed(containers)}: with config.env's settings, Compose no longer starts ${servicesOf(containers).length === 1 ? "that service" : "those services"}, and would have left ${one ? "it" : "them"} running. ${one ? "Its" : "Their"} volumes stay.`,
  );
};

// The line npm start says for the containers it could not remove.
const describeNotRemoved = (containers, reason) => {
  const one = containers.length === 1;

  return warn(
    `Could not stop and remove ${containersNamed(containers)}, whose ${servicesOf(containers).length === 1 ? "service" : "services"} Compose no longer starts with config.env's settings: ${reason}. ${one ? "It goes" : "They go"} on running beside OneUptime; npm start tries again.`,
  );
};

/*
 * Stops and removes the containers of this install's services that
 * config.env turns off (see WHY). `options` replaces the folder, the
 * environment, the file system, the output and the commands, for the
 * tests. Never throws. Returns { removed, failed }: the containers
 * ({ id, service }) it removed and could not remove.
 */
const stopTurnedOffServices = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const log = given.log || console.log;
  const runCommand = given.runCommand || defaultRunCommand;
  const result = { removed: [], failed: [] };
  // Compose run as WithConfig.sh runs it: config.env's settings, and its files.
  const composeEnv = composeEnvOf(
    env,
    configSettingsOf(cwd, fileSystem),
    cwd,
    fileSystem,
  );
  const run = (command, args, extra) => {
    return runCommand(
      command,
      args,
      Object.assign({ cwd: cwd, env: composeEnv }, extra || {}),
    );
  };

  const config = renderedComposeConfig(run, composeEnv);
  const project =
    config && typeof config.name === "string" ? config.name.trim() : "";

  if (!project) {
    return result;
  }

  const containers = run("docker", [
    "ps",
    "--all",
    "--no-trunc",
    "--filter",
    `label=${PROJECT_LABEL}=${project}`,
    "--filter",
    `label=${ONE_OFF_LABEL}=False`,
    "--format",
    `{{.ID}} {{.Label "${SERVICE_LABEL}"}}`,
  ]);

  if (!succeeded(containers)) {
    return result;
  }

  const turnedOff = turnedOffContainersOf(linesOf(containers.stdout), config);

  if (turnedOff.length === 0) {
    return result;
  }

  const ids = turnedOff.map((container) => {
    return container.id;
  });
  const stopped = run("docker", ["stop"].concat(ids), {
    timeout: STOP_TIMEOUT_MS,
  });
  const removed = succeeded(stopped)
    ? run("docker", ["rm"].concat(ids))
    : stopped;

  if (succeeded(removed)) {
    result.removed = turnedOff;
    log(describeRemoved(turnedOff));
  } else {
    result.failed = turnedOff;
    log(describeNotRemoved(turnedOff, reasonOf(removed)));
  }

  return result;
};

/*
 * Run as a script (`node ./Scripts/Install/StopTurnedOffServices.js` from
 * the repository root) by npm start, before Compose starts OneUptime.
 * Requiring it, as the tests do, only exports the functions.
 */
if (require.main === module) {
  try {
    stopTurnedOffServices();
  } catch (error) {
    // eslint-disable-next-line no-console
    console.log(
      warn(
        `Could not look for the containers of services config.env turns off: ${(error && error.message) || error}.`,
      ),
    );
  }

  process.exitCode = 0;
}

module.exports = {
  PROJECT_LABEL,
  SERVICE_LABEL,
  ONE_OFF_LABEL,
  turnedOffContainersOf,
  describeRemoved,
  describeNotRemoved,
  stopTurnedOffServices,
};
