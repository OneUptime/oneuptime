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
 * docker-compose.override.yml, is known without a change here. This file
 * keeps only what the compose files cannot say: the names scripts read and
 * the names that never reach a container on purpose. Renamed and removed
 * settings are MergeEnvTemplate.js's (RENAMED_FROM, REMOVED_SETTINGS).
 *
 * CommonJS with no dependencies, like the rest of Scripts/Install: npm start
 * runs it before anything is installed.
 */

const fs = require("fs");
const path = require("path");
// Renamed settings' old names, and settings a release removed.
const { RENAMED_FROM, REMOVED_SETTINGS } = require("./MergeEnvTemplate");

const CONFIG_FILE = "config.env";
const TEMPLATE_FILE = "config.example.env";
const BASE_COMPOSE_FILE = "docker-compose.base.yml";

// The block of docker-compose.base.yml that lists settings by name alone.
const BY_NAME_BLOCK = "x-settings-by-name";

/*
 * Names read outside OneUptime's containers, so no compose file names them:
 * by npm start, npm run update, npm run doctor and the backup scripts, by
 * Docker Compose itself (COMPOSE_*) or by the docker command (DOCKER_*).
 * Most are set in the shell for one run; config.env may hold them too.
 */
const READ_OUTSIDE_CONTAINERS = [
  "ONEUPTIME_ALLOW_MAJOR_SKIP",
  "ONEUPTIME_CONFIG_FILE",
  "ONEUPTIME_KEEP_OLD_DEFAULTS",
  "ONEUPTIME_RUN_BACKUP",
  "ONEUPTIME_SETUP_TOKEN",
  "ONEUPTIME_SKIP_BACKUP",
  "ONEUPTIME_SKIP_PREFLIGHT",
  "ONEUPTIME_TIERS_ON_OTHER_HOSTS",
  "ONEUPTIME_UPDATE_TO",
  // npm run doctor checks its value (Doctor.js).
  "NODE_TLS_REJECT_UNAUTHORIZED",
  /*
   * npm start and npm run doctor say it has no effect in config.env, and
   * that TRUSTED_CA_CERTIFICATES_FILE does what it was meant to (#12974,
   * TrustedCaCertificates.js).
   */
  "NODE_EXTRA_CA_CERTS",
];

const READ_OUTSIDE_CONTAINERS_PATTERNS = [/^COMPOSE_/, /^DOCKER_/];

/*
 * Names OneUptime's code reads that Docker Compose does not take from
 * config.env, on purpose, and what to say when config.env sets one:
 *
 *   - platform: set by the operating system, Node.js, the container image,
 *     a cloud provider or Kubernetes. A value from the shell npm start runs
 *     in must not leak into the containers: a host's PATH, TZ or proxy, or
 *     an operator's own AWS credentials. The outbound proxy reaches the app
 *     and the global Runner from config.env's HTTPS_PROXY, HTTP_PROXY and
 *     NO_PROXY alone (#12973); the other spellings stay out. Docker Compose
 *     sets NODE_EXTRA_CA_CERTS from TRUSTED_CA_CERTIFICATES_FILE (#12974).
 *   - internal: OneUptime's compose files set it for each container.
 *   - probe and runner: the probes and the runner Compose starts take their
 *     own GLOBAL_PROBE_1_..., GLOBAL_PROBE_2_... and GLOBAL_RUNNER_...
 *     settings.
 *
 * Tests/Ops/ComposeSettingsByName.test.js holds every name the server reads
 * to this: listed in the app's environment in docker-compose.base.yml, or
 * here.
 */
const NOT_PASSED = {
  platform: [
    "ALL_PROXY",
    "APP_VERSION",
    "BACKUP_POSTGRES_BIN_DIR",
    // Where the Helm chart mounts what it found in its values, for OneUptime Health (#12860).
    "CHART_FINDINGS_FILE",
    "GIT_SHA",
    // The Helm chart's release, for the app to find its migrate Job (#12889).
    "HELM_RELEASE_NAME",
    "HOME",
    "HOSTNAME",
    "JEST_WORKER_ID",
    "K8S_CLUSTER_NAME",
    "K8S_DEPLOYMENT_NAME",
    "KUBERNETES_SERVICE_HOST",
    "KUBERNETES_SERVICE_PORT",
    "LD_LIBRARY_PATH",
    "NODE_NAME",
    "NODE_OPTIONS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "ONEUPTIME_EDITION",
    "ONEUPTIME_EE_DIR",
    "PATH",
    "PGOPTIONS",
    "PGSSLMODE",
    "PLAYWRIGHT_BROWSERS_PATH",
    "POD_NAME",
    "POD_NAMESPACE",
    "POD_UID",
    "TZ",
    "UV_THREADPOOL_SIZE",
    "all_proxy",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    // Read only by the tools that generate code, migrations and evaluations.
    "AI_EVAL_JUDGE_API_KEY",
    "AI_EVAL_JUDGE_BASE_URL",
    "AI_EVAL_LLM_API_KEY",
    "AI_EVAL_LLM_BASE_URL",
    "DATABASE_MIGRATIONS_HOST",
    "DATABASE_MIGRATIONS_PORT",
    "DATABASE_PUBLISHED_PORT",
    "DATA_SECURITY_MODEL_DIRECTORY",
  ],
  internal: [
    "APP_ROLE",
    "ENABLED_FEATURES",
    // Given to each container as NODE_ENV.
    "ENVIRONMENT",
    "ONEUPTIME_URL",
    "PROBE_INGEST_URL",
    "RECEIVES_INGRESS_TRAFFIC",
    "RUN_DATABASE_MIGRATIONS_ON_BOOT",
  ],
};

const NOT_PASSED_PATTERNS = [
  // The AWS SDK's own names, and OpenTelemetry's: OneUptime's are the
  // OPENTELEMETRY_EXPORTER_OTLP_... settings.
  { pattern: /^AWS_/, kind: "platform" },
  { pattern: /^OTEL_/, kind: "platform" },
  // Kubernetes marketplace installs only: the Helm chart sets them.
  { pattern: /^ENTERPRISE_MARKETPLACE/, kind: "internal" },
  { pattern: /^PROBE_/, kind: "probe" },
  { pattern: /^ONEUPTIME_RUNNER_/, kind: "runner" },
];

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
 * The compose files whose names count: every docker-compose*.yml and
 * compose*.yml in the folder, the operator's override file among them, and
 * any file COMPOSE_FILE names.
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
    if (/^(docker-)?compose[\w.-]*\.ya?ml$/.test(entry)) {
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

const notPassedKindOf = (name) => {
  for (const kind of Object.keys(NOT_PASSED)) {
    if (NOT_PASSED[kind].indexOf(name) !== -1) {
      return kind;
    }
  }

  for (const entry of NOT_PASSED_PATTERNS) {
    if (entry.pattern.test(name)) {
      return entry.kind;
    }
  }

  return null;
};

const removedSettingOf = (name) => {
  return (
    REMOVED_SETTINGS.find((entry) => {
      return entry.name === name;
    }) || null
  );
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
 * no part of OneUptime. A removed setting is not warned about: npm run
 * update names it once. [] when `known` is null (could not be read).
 */
const settingNameFindings = (settings, known) => {
  if (!known) {
    return [];
  }

  const findings = [];

  for (const name of settings.keys()) {
    if (known.has(name) || removedSettingOf(name)) {
      continue;
    }

    if (
      READ_OUTSIDE_CONTAINERS_PATTERNS.some((pattern) => pattern.test(name))
    ) {
      continue;
    }

    const kind = notPassedKindOf(name);
    const closest = closestName(name, known);

    if (kind !== null && !closest) {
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
        : `Check the name against ${TEMPLATE_FILE}, which lists every setting, or delete the line.`,
    });
  }

  return findings;
};

module.exports = {
  BY_NAME_BLOCK,
  READ_OUTSIDE_CONTAINERS,
  NOT_PASSED,
  NAME_HINTS,
  byNameSettingsOf,
  settingsComposeReads,
  composeFilesIn,
  knownSettingNames,
  closestName,
  notPassedKindOf,
  settingNameFindings,
};
