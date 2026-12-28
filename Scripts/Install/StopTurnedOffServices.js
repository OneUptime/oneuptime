// npm start stops and removes the containers of the services config.env turns
// off, such as the global Runner the low-RAM overlay turns off: Compose leaves
// them running. The bundled Valkey's goes last, once OneUptime runs without it.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { renderedComposeConfig } = require("./Preflight");
const { askTheApp } = require("./DoctorInContainers");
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
 * The bundled Valkey is one of them too: the Rust server keeps its cache in
 * its own process, so Compose starts the valkey service only with the ha
 * profile on, or the scale overlay with a profile, and npm run update
 * empties VALKEY_HOST (ChangedDefaults.js). The valkey container a release
 * before left running goes then, as nothing uses it any more (#14400) - but
 * only after OneUptime has started without it (--after-start), as it takes
 * over what only that Valkey holds: open approvals, webhooks, marks of what
 * was deleted, queued jobs. OneUptime says once it has (leftInValkey, in its
 * answer to npm run doctor), and until then, or while it does not answer,
 * the container stays and npm start says why (#18704). Nor does it go
 * while a service Compose starts still reaches it - its VALKEY_HOST, or
 * REDIS_HOST when that is empty, as OneUptime reads them, naming the valkey
 * service or its network alias (docker-compose.base.yml): the app would be
 * left with no Valkey at all. That is so after the update from a Node.js
 * release, which runs the release before's npm run update, whose
 * ChangedDefaults.js does not empty VALKEY_HOST yet; with VALKEY_HOST kept
 * with ONEUPTIME_KEEP_OLD_DEFAULTS; and with VALKEY_HOST kept for a scale
 * tier on another server that shares this one's Valkey. That container is
 * left running, and npm start says how to keep Valkey or let it go. (The
 * scale overlay itself points the app at the bundled Valkey only with a
 * profile, with which it starts it: #14660.)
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

// The bundled Valkey's service, and the names the app reaches it by: the
// service's, and its network alias for a config.env from before the rename.
const VALKEY_SERVICE = "valkey";
const BUNDLED_VALKEY_HOSTS = ["valkey", "redis"];

// What each kind of OneUptime's leftInValkey is.
const LEFT_IN_VALKEY = {
  values: "records such as approvals and webhooks",
  queues: "queued jobs",
};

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

/*
 * Pure: the services `config` (docker compose config --format json) starts
 * that reach the bundled Valkey: their VALKEY_HOST, or REDIS_HOST when that
 * is empty, as OneUptime reads them, is the valkey service's name or its
 * network alias. [{ service, setting, host }], in order of name.
 */
const bundledValkeyUsersOf = (config) => {
  const services = (config && config.services) || {};

  return Object.keys(services)
    .sort()
    .map((service) => {
      const given = (services[service] || {}).environment;
      const environment =
        given && typeof given === "object" && !Array.isArray(given)
          ? given
          : {};
      const setting = String(environment.VALKEY_HOST || "").trim()
        ? "VALKEY_HOST"
        : "REDIS_HOST";

      return {
        service: service,
        setting: setting,
        host: String(environment[setting] || "").trim(),
      };
    })
    .filter((user) => {
      return BUNDLED_VALKEY_HOSTS.indexOf(user.host.toLowerCase()) !== -1;
    });
};

/*
 * Pure: the setting of config.env, as Compose is run with it (`composeEnv`),
 * that points the services at a Valkey: VALKEY_HOST, or REDIS_HOST when that
 * is empty. Null when neither is set, as a Compose file's own default then
 * does.
 */
const valkeySettingOf = (composeEnv) => {
  const given = composeEnv || {};

  for (const setting of ["VALKEY_HOST", "REDIS_HOST"]) {
    if (String(given[setting] || "").trim()) {
      return setting;
    }
  }

  return null;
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

// Pure: whether the container is the bundled Valkey's.
const isValkey = (container) => {
  return container.service === VALKEY_SERVICE;
};

/*
 * Pure: what only the Valkey of the release before may still hold, by the
 * app's own answer (askTheApp): "values" and "queues". Null when it did not
 * answer, or did not say: a release before 18.8.0 does not.
 */
const leftInValkeyOf = (answer) => {
  const left = answer && answer.json && answer.json.leftInValkey;

  return Array.isArray(left) ? left : null;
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

// The line npm start says for the bundled Valkey's containers it removed.
const describeRemovedValkey = (containers) => {
  const one = containers.length === 1;

  return ok(
    `Stopped and removed ${containersNamed(containers)}: OneUptime runs without Valkey now, and has taken over what ${one ? "it" : "they"} held. ${one ? "Its" : "Their"} volumes stay.`,
  );
};

/*
 * The line npm start says for the bundled Valkey's containers it leaves, as
 * OneUptime has not taken over all they hold: `left`, or null when it did
 * not say (leftInValkeyOf).
 */
const describeNotTakenOver = (containers, left) => {
  const one = containers.length === 1;
  const it = one ? "it" : "them";
  const held = one ? "it holds" : "they hold";
  const kinds = (left || [])
    .map((kind) => {
      return LEFT_IN_VALKEY[kind];
    })
    .filter(Boolean);
  const why =
    left === null
      ? `did not say whether it has taken over what ${held}`
      : `has not taken over all ${held} yet${kinds.length > 0 ? ` (${kinds.join(", and ")})` : ""}`;

  return warn(
    `Left ${containersNamed(containers)} as ${one ? "it is" : "they are"}: OneUptime runs without Valkey now, but ${why}. Do not remove ${it}: run npm start again in a few minutes, which removes ${it} once OneUptime has.`,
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
 * The line npm start says for the bundled Valkey's containers it leaves
 * running, as `users` (bundledValkeyUsersOf) still reach them; `setting`
 * is config.env's setting that points them there (valkeySettingOf), if any.
 */
const describeKeptRunning = (containers, users, setting) => {
  const it = containers.length === 1 ? "it" : "them";
  const services = servicesOf(users);
  const reached = [];

  for (const user of users) {
    const pair = `${user.setting}=${user.host}`;

    if (reached.indexOf(pair) === -1) {
      reached.push(pair);
    }
  }

  const runWithout = setting
    ? ` To run without Valkey, as OneUptime then keeps its cache in its own process, empty ${setting} in config.env: npm start removes ${it} once OneUptime runs without ${it}.`
    : "";

  return warn(
    `Left ${containersNamed(containers)} running: Compose no longer starts ${it} with config.env's settings, but the ${listed(services)} ${services.length === 1 ? "service still reaches" : "services still reach"} Valkey there (${listed(reached)}), and would be left with none. To keep Valkey, add ha to COMPOSE_PROFILES in config.env.${runWithout}`,
  );
};

/*
 * What Docker and Compose say of this install: { run, composeEnv, config,
 * turnedOff }, where turnedOff are the containers of the services config.env
 * turns off. Null when they do not say.
 */
const lookedUp = (given) => {
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const runCommand = given.runCommand || defaultRunCommand;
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
    return null;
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
    return null;
  }

  return {
    run: run,
    composeEnv: composeEnv,
    config: config,
    turnedOff: turnedOffContainersOf(linesOf(containers.stdout), config),
  };
};

/*
 * Stops and removes `containers`, and says so with `describe`:
 * { removed, failed, kept }.
 */
const removeAll = (run, containers, log, describe) => {
  const ids = containers.map((container) => {
    return container.id;
  });
  const stopped = run("docker", ["stop"].concat(ids), {
    timeout: STOP_TIMEOUT_MS,
  });
  const removed = succeeded(stopped)
    ? run("docker", ["rm"].concat(ids))
    : stopped;

  if (succeeded(removed)) {
    log(describe(containers));
    return { removed: containers, failed: [], kept: [] };
  }

  log(describeNotRemoved(containers, reasonOf(removed)));
  return { removed: [], failed: containers, kept: [] };
};

const NOTHING_DONE = { removed: [], failed: [], kept: [] };

/*
 * Stops and removes the containers of this install's services that
 * config.env turns off (see WHY), but for the bundled Valkey's. `options`
 * replaces the folder, the environment, the file system, the output and the
 * commands, for the tests. Never throws. Returns { removed, failed, kept }:
 * the containers ({ id, service }) it removed, could not remove, and left
 * running as OneUptime still needs them.
 */
const stopTurnedOffServices = (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const found = lookedUp(given);
  const goes = ((found && found.turnedOff) || []).filter((container) => {
    return !isValkey(container);
  });

  return goes.length > 0
    ? removeAll(found.run, goes, log, describeRemoved)
    : NOTHING_DONE;
};

/*
 * Once OneUptime has started: stops and removes the bundled Valkey's
 * container when config.env turns it off, no service reaches it, and
 * OneUptime has taken over what it holds (see WHY). As
 * stopTurnedOffServices otherwise.
 */
const stopTurnedOffValkey = (options) => {
  const given = options || {};
  const log = given.log || console.log;
  const found = lookedUp(given);
  const valkeys = ((found && found.turnedOff) || []).filter(isValkey);

  if (valkeys.length === 0) {
    return NOTHING_DONE;
  }

  const users = bundledValkeyUsersOf(found.config);

  if (users.length > 0) {
    log(describeKeptRunning(valkeys, users, valkeySettingOf(found.composeEnv)));
    return { removed: [], failed: [], kept: valkeys };
  }

  const left = leftInValkeyOf(askTheApp(found.run));

  if (left === null || left.length > 0) {
    log(describeNotTakenOver(valkeys, left));
    return { removed: [], failed: [], kept: valkeys };
  }

  return removeAll(found.run, valkeys, log, describeRemovedValkey);
};

/*
 * Run as a script (`node ./Scripts/Install/StopTurnedOffServices.js` from
 * the repository root) by npm start, before Compose starts OneUptime, and
 * with --after-start once it has. Requiring it, as the tests do, only
 * exports the functions.
 */
if (require.main === module) {
  try {
    if (process.argv.indexOf("--after-start") === -1) {
      stopTurnedOffServices();
    } else {
      stopTurnedOffValkey();
    }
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
  VALKEY_SERVICE,
  BUNDLED_VALKEY_HOSTS,
  turnedOffContainersOf,
  bundledValkeyUsersOf,
  valkeySettingOf,
  leftInValkeyOf,
  describeRemoved,
  describeRemovedValkey,
  describeNotRemoved,
  describeKeptRunning,
  describeNotTakenOver,
  stopTurnedOffServices,
  stopTurnedOffValkey,
};
