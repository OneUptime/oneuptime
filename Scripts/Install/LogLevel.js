// What LOG_LEVEL in config.env keeps out of OneUptime's logs: a note of `npm run doctor`'s.

const { CONFIG_FILE } = require("./Preflight");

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
 * Some chose ERROR on purpose, and keep it: the doctor says what it hides,
 * and how to show it, as a note - worth knowing and no fault, never
 * counted, and not said by `npm start`.
 *
 * LOG_LEVEL is read as the server reads it (Common/Server/Types/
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

/*
 * Pure: config.env's settings in, a note when LOG_LEVEL keeps warnings
 * (ERROR) or every line (OFF) out of the logs, made with Doctor.js's
 * `finding`.
 */
const logLevelFindings = (settings, finding) => {
  const value = String(settings.get("LOG_LEVEL") || "").trim();
  const level = logLevelOf(value);

  if (level === "ERROR") {
    return [
      finding(
        "log-level-errors-only",
        "note",
        `OneUptime logs its errors only (LOG_LEVEL=${value} in ${CONFIG_FILE}), so its warnings, such as telemetry it could not store, are not in docker compose logs; the support bundle on OneUptime Health still keeps the latest. To see them, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, or WARN for warnings without the routine lines, then run npm start.`,
      ),
    ];
  }

  if (level === "OFF") {
    return [
      finding(
        "log-level-off",
        "note",
        `OneUptime logs nothing at all (LOG_LEVEL=${value} in ${CONFIG_FILE}), not even a crash. To see what it does, set LOG_LEVEL=INFO, as config.example.env and the Helm chart do, then run npm start.`,
      ),
    ];
  }

  return [];
};

module.exports = {
  LOG_LEVELS,
  logLevelOf,
  logLevelFindings,
};
