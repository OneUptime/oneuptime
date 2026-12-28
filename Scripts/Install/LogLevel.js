// What LOG_LEVEL and each service's own *_LOG_LEVEL in config.env keep out of
// OneUptime's logs: notes of `npm run doctor`'s.

const { CONFIG_FILE } = require("./Preflight");
const { listed } = require("./StartOutput");

/*
 * WHY
 *
 * config.example.env shipped LOG_LEVEL=ERROR until #12762. So an install
 * made before then logs its errors only: a warning - telemetry that reached
 * OneUptime and could not be stored, inbound email refused for want of a
 * setting - is printed nowhere, where the Helm chart's INFO prints it.
 * `npm run update` moves an install still at ERROR to INFO once, with a
 * comment that says so, unless ONEUPTIME_KEEP_OLD_DEFAULTS keeps it
 * (ChangedDefaults.js, which leaves this note to say it in npm run doctor).
 *
 * Since #12835, each OneUptime service also has a setting of its own in
 * config.env (APP_LOG_LEVEL, GLOBAL_PROBE_1_LOG_LEVEL, ...) that wins over
 * LOG_LEVEL for that service, as docker-compose.base.yml and
 * docker-compose.scale.yml pass `${<SERVICE>_LOG_LEVEL:-${LOG_LEVEL:-}}`.
 * Only ingress takes LOG_LEVEL alone. Some quiet a noisy service on purpose,
 * and forget it months later: the doctor reads each active service's level
 * as Compose does, names every service logging errors only or nothing with
 * the setting responsible, and says which setting to empty or raise - as
 * notes, worth knowing and no fault, never counted, and not said by
 * `npm start`.
 *
 * Keeping at most one note for each of `log-level-errors-only` and
 * `log-level-off` keeps those ids stable for `--json` readers (#13108).
 *
 * Each value is read as the server reads it (Common/Server/Types/
 * ConfigLogLevel): without the spaces around it, in any case, and WARNING
 * for WARN; empty is INFO. A value the server does not know logs at INFO,
 * and the server's own answer names it under Environment configuration;
 * the doctor names it with every other value it cannot read
 * (SettingValues.js, #12879), so this says nothing more of it.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const LOG_LEVELS = ["DEBUG", "INFO", "WARN", "ERROR", "OFF"];
const SCALE_OVERLAY = "docker-compose.scale.yml";

/*
 * Every OneUptime service whose container reads LOG_LEVEL in
 * docker-compose.base.yml and docker-compose.scale.yml, in the order
 * operators read them, with the per-service setting that wins over LOG_LEVEL
 * (null when it reads LOG_LEVEL alone, as ingress does).
 *
 * `inBase`: started by docker-compose.yml by default. Services with
 * inBase: false (probe-2 from docker-compose.base.yml, and
 * docker-compose.scale.yml's worker, critical-worker and telemetry-writer)
 * count only when they are in the Compose project.
 */
const SERVICE_LOG_LEVELS = [
  { service: "app", setting: "APP_LOG_LEVEL", inBase: true },
  { service: "probe-1", setting: "GLOBAL_PROBE_1_LOG_LEVEL", inBase: true },
  { service: "probe-2", setting: "GLOBAL_PROBE_2_LOG_LEVEL", inBase: false },
  {
    service: "global-runner",
    setting: "GLOBAL_RUNNER_LOG_LEVEL",
    inBase: true,
  },
  { service: "ingress", setting: null, inBase: true },
  {
    service: "worker",
    setting: "WORKER_LOG_LEVEL",
    inBase: false,
    scaleProfile: "worker",
  },
  {
    service: "critical-worker",
    setting: "CRITICAL_WORKER_LOG_LEVEL",
    inBase: false,
    scaleProfile: "critical-worker",
  },
  {
    service: "telemetry-writer",
    setting: "TELEMETRY_WRITER_LOG_LEVEL",
    inBase: false,
    scaleProfile: "telemetry-writer",
  },
];

// LOG_LEVEL as OneUptime reads it; null for a value it does not know.
const logLevelOf = (value) => {
  const text = String(value === undefined || value === null ? "" : value)
    .trim()
    .toUpperCase();

  if (text === "") {
    return "INFO";
  }

  if (text === "WARNING") {
    return "WARN";
  }

  return LOG_LEVELS.indexOf(text) !== -1 ? text : null;
};

const fileNameOf = (file) => {
  return String(file || "")
    .trim()
    .replace(/\\/g, "/")
    .split("/")
    .pop();
};

const envOrSettingOf = (settings, env, name) => {
  if (env && Object.prototype.hasOwnProperty.call(env, name)) {
    return String(
      env[name] === undefined || env[name] === null ? "" : env[name],
    );
  }

  return String((settings && settings.get(name)) || "");
};

/*
 * The services of SERVICE_LOG_LEVELS that belong to this Compose project:
 * those in `options.services` (from `docker compose config --services`) when
 * given, or else docker-compose.yml's base services plus any scale overlay
 * tiers enabled by COMPOSE_FILE and COMPOSE_PROFILES.
 */
const activeServicesOf = (settings, options) => {
  const given = options || {};

  if (Array.isArray(given.services)) {
    const present = new Set(
      given.services.map((name) => {
        return String(name || "").trim();
      }),
    );

    return SERVICE_LOG_LEVELS.filter((entry) => {
      return present.has(entry.service);
    });
  }

  const separator =
    envOrSettingOf(settings, given.env, "COMPOSE_PATH_SEPARATOR") || ":";
  const composeFiles = envOrSettingOf(settings, given.env, "COMPOSE_FILE")
    .split(separator)
    .map(fileNameOf)
    .filter(Boolean);
  const hasScaleOverlay = composeFiles.indexOf(SCALE_OVERLAY) !== -1;
  const profiles = new Set(
    envOrSettingOf(settings, given.env, "COMPOSE_PROFILES")
      .split(",")
      .map((profile) => {
        return profile.trim();
      })
      .filter(Boolean),
  );

  return SERVICE_LOG_LEVELS.filter((entry) => {
    return (
      entry.inBase ||
      (hasScaleOverlay &&
        Boolean(entry.scaleProfile) &&
        profiles.has(entry.scaleProfile))
    );
  });
};

/*
 * Pure: each active service's effective log level as Docker Compose sets it
 * (`${<SERVICE>_LOG_LEVEL:-${LOG_LEVEL:-}}`, or `${LOG_LEVEL}` for ingress).
 */
const effectiveLogLevelsOf = (settings, options) => {
  const rawGlobal = String(settings.get("LOG_LEVEL") || "").trim();
  const globalLevel = logLevelOf(rawGlobal);

  return activeServicesOf(settings, options).map((entry) => {
    const rawOwn = entry.setting
      ? String(settings.get(entry.setting) || "").trim()
      : "";

    if (rawOwn !== "") {
      return {
        service: entry.service,
        setting: entry.setting,
        source: entry.setting,
        value: rawOwn,
        level: logLevelOf(rawOwn),
        isOwn: true,
      };
    }

    return {
      service: entry.service,
      setting: entry.setting,
      source: "LOG_LEVEL",
      value: rawGlobal,
      level: globalLevel,
      isOwn: false,
    };
  });
};

const settingAssignmentsOf = (entries, rawGlobal) => {
  const assignments = [];
  const hasGlobal = entries.some((entry) => {
    return !entry.isOwn;
  });

  if (hasGlobal) {
    assignments.push(`LOG_LEVEL=${rawGlobal}`);
  }

  for (const entry of entries) {
    if (entry.isOwn) {
      assignments.push(`${entry.source}=${entry.value}`);
    }
  }

  return assignments;
};

const ownSettingNamesOf = (entries) => {
  return entries
    .filter((entry) => {
      return entry.isOwn;
    })
    .map((entry) => {
      return entry.source;
    });
};

const fixClauseOf = (level, usesGlobal, ownNames, globalShowsWarnings) => {
  const warnClause =
    level === "ERROR" ? ", or WARN for warnings without the routine lines" : "";
  const warnParenthetical =
    level === "ERROR"
      ? " (or WARN for warnings without the routine lines)"
      : "";

  if (usesGlobal) {
    const ownClause =
      ownNames.length > 0 ? `, and empty or raise ${listed(ownNames)}` : "";

    return `set LOG_LEVEL=INFO, as config.example.env and the Helm chart do${warnClause}${ownClause}, then run npm start.`;
  }

  const oneOwn = ownNames.length === 1;
  const names = listed(ownNames);

  if (globalShowsWarnings) {
    return oneOwn
      ? `empty ${names} in ${CONFIG_FILE} so it follows LOG_LEVEL, or set ${names}=INFO${warnParenthetical}, then run npm start.`
      : `empty ${names} in ${CONFIG_FILE} so they follow LOG_LEVEL, or set them to INFO${warnParenthetical}, then run npm start.`;
  }

  return oneOwn
    ? `set ${names}=INFO in ${CONFIG_FILE}${warnClause}, then run npm start.`
    : `set ${names} to INFO in ${CONFIG_FILE}${warnClause}, then run npm start.`;
};

const noteFor = (level, entries, totalActive, rawGlobal, globalLevel) => {
  const usesGlobal = entries.some((entry) => {
    return !entry.isOwn;
  });
  const ownNames = ownSettingNamesOf(entries);
  const allActiveViaGlobal = entries.length === totalActive && usesGlobal;
  const subject = allActiveViaGlobal
    ? "OneUptime"
    : listed(
        entries.map((entry) => {
          return entry.service;
        }),
      );
  const one = allActiveViaGlobal || entries.length === 1;
  const where = `${listed(settingAssignmentsOf(entries, rawGlobal))} in ${CONFIG_FILE}`;
  const globalShowsWarnings =
    globalLevel === "DEBUG" || globalLevel === "INFO" || globalLevel === "WARN";
  const fixClause = fixClauseOf(
    level,
    usesGlobal,
    ownNames,
    globalShowsWarnings,
  );

  if (level === "OFF") {
    return `${subject} ${one ? "logs" : "log"} nothing at all (${where}), not even a crash. To see what ${one ? "it does" : "they do"}, ${fixClause}`;
  }

  const hasTelemetryService =
    allActiveViaGlobal ||
    entries.some((entry) => {
      return entry.service === "app" || entry.service === "telemetry-writer";
    });
  const example = hasTelemetryService
    ? one
      ? ", such as telemetry it could not store,"
      : ", such as telemetry that could not be stored,"
    : "";

  return `${subject} ${one ? "logs its" : "log their"} errors only (${where}), so ${one ? "its" : "their"} warnings${example} are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, ${fixClause}`;
};

/*
 * Pure: config.env's settings in, notes when LOG_LEVEL or any active
 * service's own *_LOG_LEVEL keeps warnings (ERROR) or every line (OFF) out
 * of the logs, made with Doctor.js's `finding`. `options` may pass
 * `{ services, env }`: `services` is the list from `docker compose config
 * --services` (null/undefined falls back to docker-compose.yml's base
 * services plus any scale overlay tiers enabled by COMPOSE_FILE and
 * COMPOSE_PROFILES in `env` or `settings`).
 */
const logLevelFindings = (settings, finding, options) => {
  const rawGlobal = String(settings.get("LOG_LEVEL") || "").trim();
  const globalLevel = logLevelOf(rawGlobal);
  const effective = effectiveLogLevelsOf(settings, options);
  const off = effective.filter((entry) => {
    return entry.level === "OFF";
  });
  const errorsOnly = effective.filter((entry) => {
    return entry.level === "ERROR";
  });
  const findings = [];

  if (off.length > 0) {
    findings.push(
      finding(
        "log-level-off",
        "note",
        noteFor("OFF", off, effective.length, rawGlobal, globalLevel),
      ),
    );
  }

  if (errorsOnly.length > 0) {
    findings.push(
      finding(
        "log-level-errors-only",
        "note",
        noteFor("ERROR", errorsOnly, effective.length, rawGlobal, globalLevel),
      ),
    );
  }

  return findings;
};

module.exports = {
  LOG_LEVELS,
  SERVICE_LOG_LEVELS,
  logLevelOf,
  effectiveLogLevelsOf,
  logLevelFindings,
};
