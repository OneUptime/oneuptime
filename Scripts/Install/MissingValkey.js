// Before Compose starts OneUptime: when config.env points it at the bundled
// Valkey, which Compose then does not start and which does not run, npm
// start lets OneUptime run without it.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { composeEnvOf } = require("./RunningVersion");
const { renderedComposeConfig } = require("./Preflight");
const { setSetting } = require("./EditConfig");
const { writeFileAtomically } = require("./WriteConfig");
const {
  KEEP_SETTING,
  keptOf,
  isKept,
  usesValkeyComposeProfile,
} = require("./ChangedDefaults");
const {
  BUNDLED_VALKEY_HOSTS,
  PROJECT_LABEL,
  SERVICE_LABEL,
  VALKEY_SERVICE,
  bundledValkeyUsersOf,
} = require("./StopTurnedOffServices");
const { ok, warn, listed } = require("./StartOutput");

/*
 * WHY
 *
 * OneUptime waits for the Valkey its settings name before it serves
 * anything. config.example.env shipped VALKEY_HOST=valkey up to 18.7.6, and
 * REDIS_HOST=redis before 13.0.0, and Compose started that Valkey. Now it
 * starts one only with the ha profile or a scale tier's. So an older
 * config.env on a new server, or on one whose left-over valkey container is
 * gone, named a Valkey that never came, and OneUptime never started
 * (#17210).
 *
 * npm start empties the setting then, as npm run update does
 * (ChangedDefaults.js). Where config.env says that Valkey is wanted - it is
 * kept with ONEUPTIME_KEEP_OLD_DEFAULTS, or a scale tier on another server
 * shares it - npm start turns the ha profile on instead, which starts it. A
 * valkey container that runs is StopTurnedOffServices.js's to keep or
 * remove. When Docker does not answer, nothing changes.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";
const PROFILES_SETTING = "COMPOSE_PROFILES";
const HA_PROFILE = "ha";
const DOCKER_TIMEOUT_MS = 60 * 1000;

// VALKEY_HOST, and the name it had before 13.0.0, which OneUptime still reads.
const VALKEY_HOST_SETTINGS = ["VALKEY_HOST", "REDIS_HOST"];

const defaultRunCommand = (command, args, options) => {
  const given = options || {};

  return spawnSync(command, args, {
    cwd: given.cwd,
    env: given.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    timeout: DOCKER_TIMEOUT_MS,
    maxBuffer: 64 * 1024 * 1024,
  });
};

// Pure: the names `service` (docker compose config's) is reached by.
const hostsOf = (name, service) => {
  const networks = Object.values((service && service.networks) || {});

  return networks
    .reduce(
      (hosts, network) => {
        return hosts.concat((network && network.aliases) || []);
      },
      [name, (service && service.container_name) || ""],
    )
    .map((host) => {
      return String(host).toLowerCase();
    });
};

/*
 * Pure: whether something `config` (docker compose config --format json)
 * starts, or an extra_hosts line of `user`'s service, answers to the Valkey
 * `user` (bundledValkeyUsersOf) reaches: a Valkey of the operator's own.
 */
const isAnswered = (config, user) => {
  const services = config.services || {};
  const host = user.host.toLowerCase();
  const given = (services[user.service] || {}).extra_hosts || [];
  const extraHosts = Array.isArray(given) ? given : Object.keys(given);

  return (
    Object.keys(services).some((name) => {
      return hostsOf(name, services[name]).indexOf(host) !== -1;
    }) ||
    extraHosts.some((line) => {
      return String(line).toLowerCase().split(/[=:]/)[0] === host;
    })
  );
};

// Pure: the settings that name the bundled Valkey: [{ setting, host }].
const bundledValkeySettingsOf = (settings) => {
  return VALKEY_HOST_SETTINGS.map((setting) => {
    return {
      setting: setting,
      host: String(settings.get(setting) || "").trim(),
    };
  }).filter((entry) => {
    return BUNDLED_VALKEY_HOSTS.indexOf(entry.host.toLowerCase()) !== -1;
  });
};

const settingsNamed = (entries) => {
  return listed(
    entries.map((entry) => {
      return entry.setting;
    }),
  );
};

const pairsOf = (entries) => {
  return listed(
    entries.map((entry) => {
      return `${entry.setting}=${entry.host}`;
    }),
  );
};

/*
 * Pure: why config.env wants the bundled Valkey all the same, said after
 * "as", or null.
 */
const wantedBecause = (settings, entries) => {
  const kept = keptOf(settings.get(KEEP_SETTING));

  if (
    VALKEY_HOST_SETTINGS.some((setting) => {
      return isKept(kept, setting);
    })
  ) {
    return `${KEEP_SETTING} keeps ${settingsNamed(entries)}`;
  }

  return usesValkeyComposeProfile(settings)
    ? "a scale tier config.env names shares it"
    : null;
};

// Pure: the profiles `value` lists, with ha after them.
const withHaProfile = (value) => {
  return String(value || "")
    .split(/[\s,]+/)
    .filter(Boolean)
    .concat([HA_PROFILE])
    .join(",");
};

/*
 * Pure: config.env's text in; the text that lets OneUptime start, and the
 * line to say, out. `profiles`: COMPOSE_PROFILES as Compose is run with it.
 */
const startWithoutMissingValkey = (contents, profiles) => {
  const settings = readSettings(contents);
  const entries = bundledValkeySettingsOf(settings);
  const because = wantedBecause(settings, entries);

  if (because) {
    return {
      contents: setSetting(contents, PROFILES_SETTING, withHaProfile(profiles)),
      said: `Added ${HA_PROFILE} to ${PROFILES_SETTING} in config.env, so that Compose starts Valkey: ${pairsOf(entries)} makes OneUptime wait for it, and nothing started it. It is not emptied, as ${because}.`,
    };
  }

  return {
    contents: entries.reduce((text, entry) => {
      return setSetting(text, entry.setting, "");
    }, contents),
    said: `Emptied ${settingsNamed(entries)} in config.env: ${pairsOf(entries)} made OneUptime wait for a Valkey that Compose no longer starts by itself and that does not run here. OneUptime keeps its cache in its own process instead. To run Valkey, set VALKEY_HOST=valkey and add ${HA_PROFILE} to ${PROFILES_SETTING} in config.env.`,
  };
};

// The line npm start says when config.env could not be changed.
const describeNotChanged = (entries, reason) => {
  return warn(
    `${pairsOf(entries)} in config.env makes OneUptime wait for a Valkey that Compose does not start and that does not run here, and config.env could not be changed: ${reason}. Empty ${settingsNamed(entries)} in it to run without Valkey, or add ${HA_PROFILE} to ${PROFILES_SETTING} to start it.`,
  );
};

/*
 * npm start's step (see WHY). `options` replaces the folder, the
 * environment, the file system, the output and the commands, for the tests.
 * Returns whether it changed config.env.
 */
const checkForMissingValkey = (options) => {
  const given = options || {};
  const cwd = given.cwd || process.cwd();
  const fileSystem = given.fileSystem || fs;
  const env = given.env !== undefined ? given.env : process.env;
  const log = given.log || console.log;
  const runCommand = given.runCommand || defaultRunCommand;
  const configPath = path.join(cwd, CONFIG_FILE);
  let contents = "";

  try {
    contents = fileSystem.readFileSync(configPath, "utf8");
  } catch (_error) {
    return false;
  }

  const settings = readSettings(contents);
  const entries = bundledValkeySettingsOf(settings);

  if (entries.length === 0) {
    return false;
  }

  const composeEnv = composeEnvOf(env, settings, cwd, fileSystem);
  const run = (command, args) => {
    return runCommand(command, args, { cwd: cwd, env: composeEnv });
  };
  const config = renderedComposeConfig(run, composeEnv);
  const users = bundledValkeyUsersOf(config);

  if (
    !config ||
    !config.name ||
    users.length === 0 ||
    users.some((user) => {
      return isAnswered(config, user);
    })
  ) {
    return false;
  }

  const running = run("docker", [
    "ps",
    "--quiet",
    "--filter",
    `label=${PROJECT_LABEL}=${config.name}`,
    "--filter",
    `label=${SERVICE_LABEL}=${VALKEY_SERVICE}`,
  ]);

  if (
    !running ||
    running.error ||
    running.status !== 0 ||
    String(running.stdout || "").trim() !== ""
  ) {
    return false;
  }

  const changed = startWithoutMissingValkey(
    contents,
    composeEnv[PROFILES_SETTING],
  );

  try {
    writeFileAtomically(configPath, changed.contents, {
      fileSystem: fileSystem,
    });
  } catch (error) {
    log(describeNotChanged(entries, (error && error.message) || error));

    return false;
  }

  log(ok(changed.said));

  return true;
};

/*
 * Run as a script (`node ./Scripts/Install/MissingValkey.js` from the
 * repository root) by npm start, before Compose starts OneUptime. Requiring
 * it, as the tests do, only exports the functions.
 */
if (require.main === module) {
  checkForMissingValkey();
}

module.exports = {
  VALKEY_HOST_SETTINGS,
  bundledValkeySettingsOf,
  startWithoutMissingValkey,
  checkForMissingValkey,
};
