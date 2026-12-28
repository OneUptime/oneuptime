"use strict";

/*
 * What each value in config.env is to OneUptime, read as its server reads
 * it (#12879): for npm run config -- check (Config.js), npm start
 * (Preflight.js) and npm run doctor (Doctor.js).
 *
 * Each setting's type, default and the values it takes come from
 * SettingRegistry.json, which npm run generate-settings makes from the list
 * of every setting (packages/Common/Server/Config/Settings.ts). A value is
 * read as the server's parsers read it (Common/Server/Utils/EnvParse.ts),
 * and as Common/Server/Config/SettingValues.ts reads it for OneUptime
 * Health and Admin Dashboard > Settings > Configuration: the tests run the
 * same values through both (Common/Tests/Server/Config/SettingValues.test.ts)
 * and hold them to the same answer.
 *
 * A value OneUptime cannot read is a warning: the server starts, with the
 * default, and says so in its log and on the Health page. A value it reads
 * but spells another way (LOG_LEVEL=debug is DEBUG) is a note. A secret's
 * value is never repeated in either.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, like
 * the rest of Scripts/Install: npm start runs it before anything is
 * installed.
 */

const fs = require("fs");
const path = require("path");

const REGISTRY_FILE = path.join(__dirname, "SettingRegistry.json");
const CONFIG_FILE = "config.env";

// The settings that are read from a file in their place: NAME_FILE (#12881).
const FILE_SUFFIX = "_FILE";

const registries = new Map();

/*
 * SettingRegistry.json as written, with `byName` (each setting by its name)
 * and `notReadByName` (each setting nothing reads, #14400) added; null when
 * it cannot be read or is not the list, so a check that needs it says
 * nothing rather than something wrong.
 */
const readSettingRegistry = (file) => {
  const registryFile = file || REGISTRY_FILE;

  if (registries.has(registryFile)) {
    return registries.get(registryFile);
  }

  let registry = null;

  try {
    const data = JSON.parse(fs.readFileSync(registryFile, "utf8"));

    if (data && Array.isArray(data.settings) && Array.isArray(data.prefixes)) {
      const notRead = Array.isArray(data.notRead) ? data.notRead : [];

      registry = Object.assign({}, data, {
        notRead: notRead,
        byName: new Map(
          data.settings.map((setting) => {
            return [setting.name, setting];
          }),
        ),
        notReadByName: new Map(
          notRead.map((setting) => {
            return [setting.name, setting];
          }),
        ),
      });
    }
  } catch (error) {
    registry = null;
  }

  registries.set(registryFile, registry);

  return registry;
};

// The family a name not listed one by one belongs to, by its beginning; null for none.
const settingPrefixOf = (registry, name) => {
  return (
    registry.prefixes.find((family) => {
      return name.indexOf(family.prefix) === 0;
    }) || null
  );
};

// "a", "a or b", "a, b or c".
const listed = (values) => {
  if (values.length <= 1) {
    return values.join("");
  }

  return `${values.slice(0, -1).join(", ")} or ${values[values.length - 1]}`;
};

const isUnset = (raw) => {
  return raw === undefined || raw === null || String(raw).trim() === "";
};

// The words the server's parsers use for a number out of its range; null when in it.
const rangeProblemOf = (setting, value) => {
  if (
    setting.min !== undefined &&
    (setting.isMinExcluded ? value <= setting.min : value < setting.min)
  ) {
    return setting.isMinExcluded
      ? `must be more than ${setting.min}`
      : `must be at least ${setting.min}`;
  }

  if (setting.max !== undefined && value > setting.max) {
    return `must be at most ${setting.max}`;
  }

  return null;
};

// What a number setting takes, in words: "a whole number, 1 or more".
const numberExpected = (setting, noun) => {
  if (setting.min !== undefined && setting.max !== undefined) {
    return `${noun} from ${setting.min} to ${setting.max}`;
  }

  if (setting.min !== undefined) {
    return setting.isMinExcluded
      ? `${noun} more than ${setting.min}`
      : `${noun}, ${setting.min} or more`;
  }

  if (setting.max !== undefined) {
    return `${noun}, at most ${setting.max}`;
  }

  return noun;
};

/*
 * How OneUptime reads `raw` for `setting` (an entry of SettingRegistry.json):
 *
 *   { state: "unset" }                 empty or not there: its default applies
 *   { state: "valid", value }          read as written
 *   { state: "respelled", value }      read, but OneUptime spells it `value`:
 *                                      debug is DEBUG, WARNING is WARN
 *   { state: "invalid", reason, expected }
 *                                      not read, so its default applies:
 *                                      `reason` as the server's log says it,
 *                                      `expected` what it takes
 *
 * A setting of any other type (text, an address, a secret) is valid when
 * set: the server reads it as written.
 */
const readSettingValue = (setting, raw) => {
  if (isUnset(raw)) {
    return { state: "unset" };
  }

  const text = String(raw);
  const trimmed = text.trim();

  if (setting.type === "boolean") {
    let read = setting.isExact ? text : trimmed.toLowerCase();

    // Another spelling the server reads as true or false: 0.
    if (
      !setting.isExact &&
      setting.aliases &&
      Object.prototype.hasOwnProperty.call(setting.aliases, read)
    ) {
      read = setting.aliases[read];
    }

    if (read === "true" || read === "false") {
      return text === read
        ? { state: "valid", value: read }
        : { state: "respelled", value: read };
    }

    return {
      state: "invalid",
      reason: setting.isExact
        ? "expected true or false, exactly as written"
        : "expected true or false",
      expected: ["true", "false"],
    };
  }

  if (setting.type === "enum") {
    const values = setting.values || [];
    const aliases = setting.aliases || {};
    let found = null;

    if (setting.isExact) {
      found = values.indexOf(text) !== -1 ? text : null;
    } else {
      found =
        values.find((candidate) => {
          return candidate.toLowerCase() === trimmed.toLowerCase();
        }) || null;

      if (found === null) {
        const alias = Object.keys(aliases).find((spelling) => {
          return spelling.toLowerCase() === trimmed.toLowerCase();
        });

        found = alias !== undefined ? aliases[alias] : null;
      }
    }

    if (found !== null) {
      return text === found
        ? { state: "valid", value: found }
        : { state: "respelled", value: found };
    }

    return {
      state: "invalid",
      reason: `expected ${listed(values)}${setting.isExact ? ", exactly as written" : ""}`,
      expected: values.slice(),
    };
  }

  if (
    setting.type === "integer" ||
    setting.type === "duration" ||
    setting.type === "number"
  ) {
    const isWhole = setting.type !== "number";
    // Digits alone, as parseIntEnvVar reads them, unless it is read as any number (1e3).
    const isDigitsOnly = isWhole && !setting.isAnyNumberForm;
    const value = Number(trimmed);
    const noun = isWhole ? "a whole number" : "a number";

    if (
      (isDigitsOnly && !/^-?\d+$/.test(trimmed)) ||
      !Number.isFinite(value) ||
      (isWhole && !Number.isSafeInteger(value))
    ) {
      return {
        state: "invalid",
        reason: isWhole ? "expected a whole number" : "expected a number",
        expected: [numberExpected(setting, noun)],
      };
    }

    const problem = rangeProblemOf(setting, value);

    if (problem) {
      return {
        state: "invalid",
        reason: problem,
        expected: [numberExpected(setting, noun)],
      };
    }

    return { state: "valid", value: String(value) };
  }

  return { state: "valid", value: text };
};

/*
 * Whether a value is the setting's secret: never repeated, in a finding or
 * anywhere else.
 */
const isSecret = (setting) => {
  return Boolean(setting && setting.secret);
};

/*
 * Pure: the settings (a Map of name to value, as config.env holds them) and
 * the list in, a finding for each value OneUptime cannot read (warn) and
 * each it reads but spells another way (note), each with the line to write
 * instead. Names the list does not hold are ConfigSettings.js's to name.
 *
 * options.where says where the settings are ("in config.env" when not
 * given), and options.fix what applies a change ("then run npm start").
 */
const settingValueFindings = (settings, registry, options) => {
  if (!registry) {
    return [];
  }

  const where = (options && options.where) || `in ${CONFIG_FILE}`;
  const apply = (options && options.apply) || "then run npm start";
  const findings = [];

  for (const [name, raw] of settings) {
    const setting = registry.byName.get(name);

    // Nothing reads it, so its value is nothing to check (ConfigSettings.js says so, #14400).
    if (
      !setting ||
      (registry.notReadByName && registry.notReadByName.has(name))
    ) {
      continue;
    }

    const read = readSettingValue(setting, raw);
    const shown = isSecret(setting) ? name : `${name}=${String(raw).trim()}`;

    if (read.state === "invalid") {
      const fallback =
        setting.default !== undefined && setting.default !== ""
          ? isSecret(setting)
            ? "its default"
            : setting.default
          : "nothing";
      const isWord = setting.type === "boolean" || setting.type === "enum";

      findings.push({
        // The server's id for the same problem (InstallationHealthFindingId, #12821).
        id: "invalid-environment-config",
        component: name,
        level: "warn",
        name: name,
        message: `${shown} ${where} is not a value OneUptime reads (${read.reason}), so it uses ${fallback} instead.`,
        fix: isWord
          ? `Write ${listed(
              read.expected.map((value) => {
                return `${name}=${value}`;
              }),
            )} ${where}, ${apply}.`
          : `Set ${name} ${where} to ${read.expected[0]}, ${apply}.`,
      });
      continue;
    }

    if (read.state === "respelled" && !isSecret(setting)) {
      findings.push({
        id: "setting-value-respelled",
        component: name,
        level: "note",
        name: name,
        message: `${shown} ${where} works, as ${read.value}.`,
        fix: `Write it ${name}=${read.value}, as OneUptime spells it.`,
      });
    }
  }

  return findings;
};

/*
 * The value OneUptime runs a setting with: config.env's when it reads it,
 * else the list's default. undefined for neither.
 */
const runningValueOf = (settings, registry, name) => {
  const setting = registry.byName.get(name);

  if (!setting) {
    return undefined;
  }

  const read = readSettingValue(setting, settings.get(name));

  if (read.state === "valid" || read.state === "respelled") {
    return read.value;
  }

  return setting.default;
};

// An amount of bytes as people read it: "1 GB", "250 MB".
const bytesInWords = (bytes) => {
  const units = [
    [1000 * 1000 * 1000 * 1000, "TB"],
    [1000 * 1000 * 1000, "GB"],
    [1000 * 1000, "MB"],
  ];

  for (const [size, unit] of units) {
    if (bytes >= size) {
      return `${Math.round((bytes / size) * 10) / 10} ${unit}`;
    }
  }

  return `${bytes} bytes`;
};

/*
 * Pure: settings that do not agree with the server they run on. `disk` is
 * the disk ClickHouse keeps its data on, as DataDisk.diskAt says it
 * ({ freeBytes, totalBytes, mountPoint }), or null when that cannot be
 * told: then nothing is said of it.
 *
 * The session replay budget: SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY
 * is what one project's recordings may take each day. One day of one
 * project's at that budget filling what is free of ClickHouse's disk stops
 * every datastore on it, so it is said.
 */
const settingAgreementFindings = (settings, registry, context) => {
  const findings = [];
  const disk = context && context.disk;

  if (!registry || !disk || !(disk.freeBytes > 0)) {
    return findings;
  }

  const isRecording =
    runningValueOf(settings, registry, "SESSION_REPLAY_INGEST_ENABLED") !==
    "false";
  const budget = Number(
    runningValueOf(
      settings,
      registry,
      "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
    ),
  );

  if (isRecording && Number.isFinite(budget) && budget >= disk.freeBytes) {
    findings.push({
      id: "session-replay-budget-exceeds-disk",
      level: "warn",
      name: "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
      message: `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY lets one project's session recordings take ${bytesInWords(budget)} a day, and the disk ClickHouse keeps them on${disk.mountPoint ? ` (${disk.mountPoint})` : ""} has ${bytesInWords(disk.freeBytes)} free: one day of them could fill it, and stop the databases on it.`,
      fix: `Set SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY in ${CONFIG_FILE} to a small part of the disk's free space, in bytes, then run npm start.`,
    });
  }

  return findings;
};

/*
 * A name of the list, or of a family it lists. A name ending in _FILE is
 * the file a secret is read from in its place when the list holds the
 * secret (#12881).
 */
const isRegisteredName = (registry, name) => {
  if (registry.byName.has(name) || settingPrefixOf(registry, name)) {
    return true;
  }

  return (
    name.length > FILE_SUFFIX.length &&
    name.slice(-FILE_SUFFIX.length) === FILE_SUFFIX &&
    registry.byName.has(name.slice(0, -FILE_SUFFIX.length))
  );
};

module.exports = {
  REGISTRY_FILE,
  readSettingRegistry,
  settingPrefixOf,
  readSettingValue,
  settingValueFindings,
  runningValueOf,
  settingAgreementFindings,
  isRegisteredName,
  listed,
};
