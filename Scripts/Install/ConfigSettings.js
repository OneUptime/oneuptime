"use strict";

/*
 * Which names in config.env reach OneUptime, for npm start (Preflight.js),
 * npm run doctor (Doctor.js) and npm run update (MergeEnvTemplate.js).
 *
 * On Docker Compose a setting reaches a container only when a compose file
 * names it: as ${NAME} in a value, or by name alone in the
 * x-settings-by-name block of docker-compose.base.yml, which hands the app
 * container every other setting OneUptime's server reads. npm start exports
 * config.env before it runs Compose (WithConfig.sh), so both take
 * config.env's values. Any other name in config.env is read by nobody, and
 * nothing used to say so: PORT=4000 left OneUptime on port 80 (#2195), and
 * PROVISON_SSL=true left HTTPS off. settingNameFindings says it, with the
 * name that was probably meant. It only warns: a start never stops for a
 * name, and no line of config.env is changed.
 *
 * The names a setting can reach OneUptime by are read from the compose
 * files themselves, so a setting added to them, or to the operator's own
 * docker-compose.override.yml, is known without a change here. What the
 * compose files cannot say - the names scripts read, and the names that
 * never reach a container on purpose - comes from the list of every
 * setting (SettingRegistry.json, made from packages/Common/Server/Config/
 * Settings.ts by npm run generate-settings, #12879): a setting's owner and
 * what reads it. Renamed and removed settings are MergeEnvTemplate.js's
 * (RENAMED_FROM, REMOVED_SETTINGS).
 *
 * CommonJS with no dependencies, like the rest of Scripts/Install: npm start
 * runs it before anything is installed.
 */

const fs = require("fs");
const path = require("path");
// Renamed settings' old names, and settings a release removed.
const { RENAMED_FROM, REMOVED_SETTINGS } = require("./MergeEnvTemplate");
// The list of every setting, as SettingRegistry.json holds it.
const { readSettingRegistry } = require("./SettingValues");

const CONFIG_FILE = "config.env";
const TEMPLATE_FILE = "config.example.env";
// Every setting OneUptime reads: config.example.env leaves OneUptime Cloud's out (#12851).
const SETTINGS_REFERENCE_URL =
  "https://oneuptime.com/docs/self-hosted/settings-reference";
const BASE_COMPOSE_FILE = "docker-compose.base.yml";

// The block of docker-compose.base.yml that lists settings by name alone.
const BY_NAME_BLOCK = "x-settings-by-name";

/*
 * The list's settings (SettingRegistry.json), [] when it cannot be read:
 * then nothing is said about names, rather than every name said to be
 * unknown (knownSettingNames).
 */
const registeredSettings = () => {
  const registry = readSettingRegistry();

  return registry ? registry.settings : [];
};

const registeredFamilies = () => {
  const registry = readSettingRegistry();

  return registry ? registry.prefixes : [];
};

const isReadBy = (entry, reader) => {
  return Array.isArray(entry.readBy) && entry.readBy.indexOf(reader) !== -1;
};

/*
 * Names read outside OneUptime's containers, so no compose file names them:
 * by npm start, npm run update, npm run doctor and the backup scripts (the
 * list's settings read by "scripts"), by Docker Compose itself (COMPOSE_*)
 * or by the docker command (DOCKER_*). config.env may hold them, but for
 * the switches for one run of a command, which only the shell gives
 * (oneRunCommandOf).
 */
const READ_OUTSIDE_CONTAINERS = registeredSettings()
  .filter((setting) => {
    return isReadBy(setting, "scripts");
  })
  .map((setting) => {
    return setting.name;
  });

const READ_OUTSIDE_CONTAINERS_PATTERNS = registeredFamilies()
  .filter((family) => {
    return isReadBy(family, "compose");
  })
  .map((family) => {
    return new RegExp(`^${family.prefix}`);
  });

/*
 * Names OneUptime's code reads that Docker Compose does not take from
 * config.env, on purpose, and what to say when config.env sets one - the
 * list's settings and families by their owner:
 *
 *   - platform: set by the operating system, Node.js, the container image,
 *     a cloud provider or Kubernetes. A value from the shell npm start runs
 *     in must not leak into the containers: a host's PATH, TZ or proxy, or
 *     an operator's own AWS credentials. The outbound proxy reaches the app
 *     and the global Runner from config.env's HTTPS_PROXY, HTTP_PROXY and
 *     NO_PROXY alone (#12973), OneUptime's own settings; the other
 *     spellings stay out.
 *   - internal: OneUptime's compose files set it for each container:
 *     NODE_EXTRA_CA_CERTS from TRUSTED_CA_CERTIFICATES_FILE (#12974).
 *   - probe and runner: the probes and the runner Compose starts take their
 *     own GLOBAL_PROBE_1_..., GLOBAL_PROBE_2_... and GLOBAL_RUNNER_...
 *     settings.
 *
 * Tests/Ops/ComposeSettingsByName.test.js holds every name the server reads
 * to this: listed in the app's environment in docker-compose.base.yml, or
 * kept out here.
 */
const NOT_PASSED = {
  platform: [],
  internal: [],
};

for (const setting of registeredSettings()) {
  if (setting.owner === "platform" || setting.owner === "internal") {
    NOT_PASSED[setting.owner].push(setting.name);
  }
}

const NOT_PASSED_PATTERNS = registeredFamilies()
  .filter((family) => {
    return family.owner !== "oneuptime";
  })
  .map((family) => {
    let kind = family.owner === "platform" ? "platform" : "internal";

    if (family.owner !== "platform" && isReadBy(family, "probe")) {
      kind = "probe";
    } else if (family.owner !== "platform" && isReadBy(family, "runner")) {
      kind = "runner";
    }

    return { pattern: new RegExp(`^${family.prefix}`), kind: kind };
  });

/*
 * Names people guess, and the setting they are after. A name close to a
 * real one is found without a hint (closestName).
 */
const NAME_HINTS = {
  PORT: "ONEUPTIME_HTTP_PORT",
  HTTP_PORT: "ONEUPTIME_HTTP_PORT",
  ONEUPTIME_PORT: "ONEUPTIME_HTTP_PORT",
  DOMAIN: "HOST",
  HOSTNAME: "HOST",
  HOST_NAME: "HOST",
  ONEUPTIME_HOST: "HOST",
  SSL: "PROVISION_SSL",
  HTTPS: "PROVISION_SSL",
};

const isComment = (line) => {
  const trimmed = line.trim();

  return trimmed.startsWith("#") || trimmed.startsWith("//");
};

/*
 * The names the x-settings-by-name block of a compose file lists: each
 * `  NAME:` line, indented once, after the block's own line and before the
 * next line that is not indented.
 */
const byNameSettingsOf = (composeText) => {
  const lines = String(composeText).split("\n");
  const start = lines.findIndex((line) => {
    return line.startsWith(`${BY_NAME_BLOCK}:`);
  });
  const names = [];

  if (start === -1) {
    return names;
  }

  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "" || isComment(line)) {
      continue;
    }

    const entry = /^ {2}([A-Za-z_][A-Za-z0-9_]*):\s*$/.exec(line);

    if (!entry) {
      break;
    }

    names.push(entry[1]);
  }

  return names;
};

/*
 * Every name a compose file takes from config.env: ${NAME}, ${NAME:-x},
 * ${NAME-x}, ${NAME:?x} and ${NAME?x} in its values ($${...} is a literal
 * dollar sign, not a name), and the x-settings-by-name block's names.
 */
const settingsComposeReads = (composeText) => {
  const text = String(composeText);
  const names = new Set(byNameSettingsOf(text));
  const interpolated = /(^|[^$])\$\{([A-Za-z_][A-Za-z0-9_]*)/g;
  let match;

  while ((match = interpolated.exec(text)) !== null) {
    names.add(match[2]);
  }

  return names;
};

/*
 * Compose files every checkout holds that no install runs with config.env,
 * so their names are no install's settings. docker-compose.rust.yml is the
 * Rust preview's own stack (#13706), started only as `docker compose -f
 * docker-compose.rust.yml up`: its ${PORT} is the port that stack publishes,
 * and counting it made PORT=4000 in config.env look like a setting OneUptime
 * reads, when it does nothing (#2195). A file COMPOSE_FILE names counts all
 * the same.
 */
const NOT_AN_INSTALLS_COMPOSE_FILES = ["docker-compose.rust.yml"];

/*
 * The compose files whose names count: every docker-compose*.yml and
 * compose*.yml in the folder, the operator's override file among them, but
 * for NOT_AN_INSTALLS_COMPOSE_FILES, and any file COMPOSE_FILE names.
 */
const composeFilesIn = (cwd, settings) => {
  const files = [];
  let entries = [];

  try {
    entries = fs.readdirSync(cwd);
  } catch (error) {
    entries = [];
  }

  for (const entry of entries.slice().sort()) {
    if (
      /^(docker-)?compose[\w.-]*\.ya?ml$/.test(entry) &&
      NOT_AN_INSTALLS_COMPOSE_FILES.indexOf(entry) === -1
    ) {
      files.push(path.join(cwd, entry));
    }
  }

  const composeFile = settings && settings.get("COMPOSE_FILE");

  if (composeFile) {
    const separator =
      (settings && settings.get("COMPOSE_PATH_SEPARATOR")) ||
      (process.platform === "win32" ? ";" : ":");

    for (const file of String(composeFile).split(separator)) {
      const full = path.resolve(cwd, file.trim());

      if (file.trim() !== "" && files.indexOf(full) === -1) {
        files.push(full);
      }
    }
  }

  return files;
};

const templateNamesOf = (templateText) => {
  const names = [];

  for (const line of String(templateText).split("\n")) {
    const match = /^([A-Za-z_][A-Za-z0-9_]*)=/.exec(line);

    if (match) {
      names.push(match[1]);
    }
  }

  return names;
};

/*
 * Every name config.env may hold that something reads: the template's,
 * the compose files', the scripts', and the old names of renamed settings.
 * null when the template or docker-compose.base.yml cannot be read, as in a
 * folder that is no OneUptime checkout: then nothing is said about names,
 * rather than every name said to be unknown.
 */
const knownSettingNames = (cwd, settings) => {
  let template;
  let base;

  try {
    template = fs.readFileSync(path.join(cwd, TEMPLATE_FILE), "utf8");
    base = fs.readFileSync(path.join(cwd, BASE_COMPOSE_FILE), "utf8");
  } catch (error) {
    return null;
  }

  const known = new Set(templateNamesOf(template));

  for (const name of settingsComposeReads(base)) {
    known.add(name);
  }

  for (const file of composeFilesIn(cwd, settings)) {
    try {
      for (const name of settingsComposeReads(fs.readFileSync(file, "utf8"))) {
        known.add(name);
      }
    } catch (error) {
      // A file COMPOSE_FILE names and that is not there: Compose says so.
    }
  }

  for (const name of READ_OUTSIDE_CONTAINERS.concat(
    Object.values(RENAMED_FROM),
  )) {
    known.add(name);
  }

  // Every setting of OneUptime's own the list holds: each reaches what reads it.
  for (const setting of registeredSettings()) {
    if (setting.owner === "oneuptime") {
      known.add(setting.name);
    }
  }

  return known;
};

// Edit distance, with a swap of two neighbours counted as one edit.
const distance = (a, b) => {
  const rows = [];

  for (let i = 0; i <= a.length; i++) {
    rows.push([i]);
  }

  for (let j = 1; j <= b.length; j++) {
    rows[0][j] = j;
  }

  for (let i = 1; i <= a.length; i++) {
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;

      rows[i][j] = Math.min(
        rows[i - 1][j] + 1,
        rows[i][j - 1] + 1,
        rows[i - 1][j - 1] + cost,
      );

      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) {
        rows[i][j] = Math.min(rows[i][j], rows[i - 2][j - 2] + 1);
      }
    }
  }

  return rows[a.length][b.length];
};

/*
 * The known name `name` most likely meant: the same name in capitals, a
 * hint, or the nearest name at most two edits away (one for a short name).
 * null when none is close.
 */
const closestName = (name, known) => {
  const upper = name.toUpperCase();

  if (upper !== name && known.has(upper)) {
    return upper;
  }

  if (NAME_HINTS[upper] && known.has(NAME_HINTS[upper])) {
    return NAME_HINTS[upper];
  }

  const allowed = upper.length < 8 ? 1 : 2;
  let best = null;
  let bestDistance = allowed + 1;

  for (const candidate of Array.from(known).sort()) {
    if (Math.abs(candidate.length - upper.length) > allowed) {
      continue;
    }

    const apart = distance(upper, candidate);

    if (apart < bestDistance) {
      best = candidate;
      bestDistance = apart;
    }
  }

  return best;
};

// What runs inside OneUptime's containers, as the list names it.
const CONTAINER_READERS = ["app", "probe", "runner", "ingress", "datastore"];

/*
 * Why Docker Compose keeps a name out of OneUptime's containers: platform,
 * internal, probe or runner; outside for a setting of OneUptime's that only
 * Docker Compose itself or the scripts on this server read
 * (DATABASE_PUBLISHED_PORT, or ENVIRONMENT, which each container gets as
 * NODE_ENV); null for a name it does not keep out. A name the list holds
 * is that setting, even where it begins as a family does:
 * PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS is the app's.
 */
const notPassedKindOf = (name) => {
  const registry = readSettingRegistry();
  const setting = registry ? registry.byName.get(name) : null;

  if (setting) {
    if (setting.owner === "platform" || setting.owner === "internal") {
      return setting.owner;
    }

    return CONTAINER_READERS.some((reader) => {
      return isReadBy(setting, reader);
    })
      ? null
      : "outside";
  }

  for (const entry of NOT_PASSED_PATTERNS) {
    if (entry.pattern.test(name)) {
      return entry.kind;
    }
  }

  return null;
};

/*
 * The command a switch for one run is given to, as the list says
 * (forOneRunOf): ONEUPTIME_UPDATE_TO=18.3.0 npm run update. That command
 * reads it from the shell it runs in and never from config.env, so in
 * config.env it did nothing, and nothing said so (#13036). null for any
 * other name.
 */
const oneRunCommandOf = (name) => {
  const registry = readSettingRegistry();
  const setting = registry ? registry.byName.get(name) : null;

  return setting && setting.forOneRunOf ? setting.forOneRunOf : null;
};

// A value as a shell takes it after NAME=: in quotes when it holds a character a shell reads.
const shellValueOf = (value) => {
  return /^[A-Za-z0-9_./:@%+,=-]+$/.test(value)
    ? value
    : `'${value.replace(/'/g, "'\\''")}'`;
};

/*
 * The setting `name` is, when nothing reads it any more (#14400): one a
 * release stopped reading, or one the list still holds that this release's
 * code does not read (SettingRegistry.json's notRead, which npm run
 * generate-settings makes from the code). null for any other name.
 */
const notReadSettingOf = (name) => {
  const registry = readSettingRegistry();

  if (registry && registry.notReadByName) {
    return registry.notReadByName.get(name) || null;
  }

  return (
    REMOVED_SETTINGS.find((entry) => {
      return entry.name === name;
    }) || null
  );
};

/*
 * Whether `value` in config.env sets a setting nothing reads: not empty,
 * and not a value a release ships for one the list still holds, which
 * config.env has without anyone choosing it.
 */
const setsNotReadSetting = (notRead, value) => {
  const trimmed = String(
    value === undefined || value === null ? "" : value,
  ).trim();

  return (
    trimmed !== "" &&
    (Array.isArray(notRead.shipped) ? notRead.shipped : []).indexOf(trimmed) ===
      -1
  );
};

// What npm start, npm run doctor and npm run config -- check say of a setting nothing reads that config.env sets.
const describeNotReadSetting = (name, notRead) => {
  return {
    message: `${name} in ${CONFIG_FILE} does nothing: ${notRead.why}${notRead.lastShippedIn ? ` ${notRead.lastShippedIn} was the last release with it.` : ""}`,
    fix: `Delete ${name} from ${CONFIG_FILE}.`,
  };
};

const NOT_PASSED_SAYS = {
  platform: (name) => {
    return {
      message: `${name} in ${CONFIG_FILE} does not reach OneUptime: Docker Compose passes OneUptime's containers only OneUptime's own settings, and ${name} is set by the system they run on.`,
      fix: `Delete ${name} from ${CONFIG_FILE}. To set it in a container anyway, add it to that service's environment in a docker-compose.override.yml.`,
    };
  },
  internal: (name) => {
    return {
      message: `${name} in ${CONFIG_FILE} does nothing: OneUptime's compose files set ${name} for each container themselves.`,
      fix: `Delete ${name} from ${CONFIG_FILE}.`,
    };
  },
  probe: (name) => {
    return {
      message: `${name} in ${CONFIG_FILE} does not reach the probes Docker Compose runs: they take the GLOBAL_PROBE_1_... and GLOBAL_PROBE_2_... settings in ${CONFIG_FILE}.`,
      fix: `To set ${name} for a probe, add it to that probe's environment (probe-1 or probe-2) in a docker-compose.override.yml, and delete it from ${CONFIG_FILE}.`,
    };
  },
  runner: (name) => {
    return {
      message: `${name} in ${CONFIG_FILE} does not reach the runner Docker Compose runs: it takes the GLOBAL_RUNNER_... settings in ${CONFIG_FILE}.`,
      fix: `To set ${name} for the runner, add it to the global-runner service's environment in a docker-compose.override.yml, and delete it from ${CONFIG_FILE}.`,
    };
  },
};

/*
 * Pure: config.env's settings (a Map, as readSettings reads them) and the
 * known names in, a warning out for each name in config.env that reaches
 * no part of OneUptime, for each switch for one run it holds a value for,
 * and for each setting it sets that nothing reads any more (#14400): the
 * server names that one as it starts too. A setting nothing reads is not
 * warned about while it is empty, or at a value a release ships: nobody
 * set it. [] when `known` is null (could not be read).
 */
const settingNameFindings = (settings, known) => {
  if (!known) {
    return [];
  }

  const findings = [];

  for (const name of settings.keys()) {
    const command = oneRunCommandOf(name);

    if (command) {
      const value = String(settings.get(name) || "").trim();

      // Empty, it asks for nothing, as unset.
      if (value !== "") {
        findings.push({
          id: "setting-for-one-run",
          component: name,
          level: "warn",
          name: name,
          message: `${name} in ${CONFIG_FILE} does nothing: ${command} reads it only from the shell it runs in, for that one run, as in ${name}=${shellValueOf(value)} ${command}.`,
          fix: `Delete ${name} from ${CONFIG_FILE}, and give it to the run that needs it: ${name}=${shellValueOf(value)} ${command}.`,
        });
      }

      continue;
    }

    const notRead = notReadSettingOf(name);

    if (notRead) {
      if (setsNotReadSetting(notRead, settings.get(name))) {
        findings.push(
          Object.assign(
            {
              id: "setting-no-longer-read",
              component: name,
              level: "warn",
              name: name,
            },
            describeNotReadSetting(name, notRead),
          ),
        );
      }

      continue;
    }

    if (known.has(name)) {
      continue;
    }

    if (
      READ_OUTSIDE_CONTAINERS_PATTERNS.some((pattern) => pattern.test(name))
    ) {
      continue;
    }

    const kind = notPassedKindOf(name);
    const closest = closestName(name, known);

    // A setting of OneUptime's read outside the containers is known: never here.
    if (kind !== null && NOT_PASSED_SAYS[kind] && !closest) {
      findings.push(
        Object.assign(
          {
            id: "setting-not-passed",
            component: name,
            level: "warn",
            name: name,
          },
          NOT_PASSED_SAYS[kind](name),
        ),
      );
      continue;
    }

    findings.push({
      id: "setting-unknown",
      component: name,
      level: "warn",
      name: name,
      message: closest
        ? `${name} in ${CONFIG_FILE} is not a setting OneUptime reads, so it does nothing. Did you mean ${closest}?`
        : `${name} in ${CONFIG_FILE} is not a setting OneUptime reads, so it does nothing.`,
      fix: closest
        ? `Rename ${name} to ${closest} in ${CONFIG_FILE}, then run npm start.`
        : `Check the name against ${SETTINGS_REFERENCE_URL}, which lists every setting, or delete the line.`,
    });
  }

  return findings;
};

module.exports = {
  BY_NAME_BLOCK,
  READ_OUTSIDE_CONTAINERS,
  READ_OUTSIDE_CONTAINERS_PATTERNS,
  NOT_PASSED,
  NOT_PASSED_PATTERNS,
  NAME_HINTS,
  byNameSettingsOf,
  settingsComposeReads,
  composeFilesIn,
  knownSettingNames,
  closestName,
  notPassedKindOf,
  oneRunCommandOf,
  notReadSettingOf,
  setsNotReadSetting,
  describeNotReadSetting,
  settingNameFindings,
};
