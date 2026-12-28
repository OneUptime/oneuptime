// The files Docker Compose reads under npm start and the other npm scripts,
// as Scripts/Install/WithConfig.sh hands them to it: for the scripts that run
// Compose themselves (Preflight.js, Doctor.js, GenerateDatabasePassword.js,
// RunningVersion.js), so each reads the project npm start starts.

const fs = require("fs");
const path = require("path");

/*
 * WHY
 *
 * Compose reads docker-compose.override.yml by itself only while
 * COMPOSE_FILE is unset and no -f names the files. The guide puts real
 * settings there - IPv6 on OneUptime's network, PostgreSQL published on a
 * private address, an email provider's mounted credentials - and npm start,
 * the doctor and the guide told a small server to name the low-RAM overlay
 * in COMPOSE_FILE, and the scale overlay is named there too. Each dropped
 * the override without a word: email stopped when the credentials went, IPv6
 * visitors no longer reached the server, a published port closed (#12841).
 *
 * So when COMPOSE_FILE names files, and none of Compose's override names,
 * WithConfig.sh adds the override Compose would have read by itself - the
 * first of OVERRIDE_FILES in the folder - last, so it still has the last
 * word, and says so on stderr. An empty COMPOSE_FILE names no file, and
 * Compose refuses it ("compose file "" ... is a directory"), so it is read
 * as unset.
 *
 * The low-RAM profile is one setting, ONEUPTIME_COMPOSE_OVERLAY=low-ram,
 * which npm start and the installer write to config.env on a server with
 * less than 8 GB when asked (#12848): a COMPOSE_FILE typed before npm start
 * was gone at the next npm start or npm run update, and a small server was
 * back on the full stack without a word. WithConfig.sh adds the overlay
 * just after docker-compose.yml, so files COMPOSE_FILE names after it, and
 * the override, keep their word over it.
 *
 * The scripts that run Compose themselves hand it the same COMPOSE_FILE
 * (composeEnvOf): a check that read another project would check ports,
 * services or a database volume npm start does not use.
 * Tests/Ops/ComposeFiles.test.js holds this file and WithConfig.sh to each
 * other.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const BASE_COMPOSE_FILE = "docker-compose.yml";

/*
 * Compose's override names, in the order it looks for them in the folder of
 * docker-compose.yml: it reads the first it finds, and only that one.
 */
const OVERRIDE_FILES = [
  "compose.override.yml",
  "compose.override.yaml",
  "docker-compose.override.yml",
  "docker-compose.override.yaml",
];

/*
 * The setting that turns an overlay on, the overlays it turns on by the
 * value it takes, and the value that turns none on: it records too that
 * the low-RAM profile npm start offers was turned down. Empty turns none on.
 */
const OVERLAY_SETTING = "ONEUPTIME_COMPOSE_OVERLAY";
const OVERLAYS = {
  "low-ram": "docker-compose.low-ram.yml",
};
const NO_OVERLAY = "none";

const textOf = (value) => {
  return value === undefined || value === null ? "" : String(value);
};

// The name of a file COMPOSE_FILE lists, without its folder: as WithConfig.sh reads it.
const fileNameOf = (file) => {
  return textOf(file).trim().split("/").pop().split("\\").pop();
};

// The files a COMPOSE_FILE lists, as written: split at each separator.
const entriesOf = (composeFile, separator) => {
  return textOf(composeFile).split(separator);
};

// The overlay file a value of ONEUPTIME_COMPOSE_OVERLAY turns on, or null.
const overlayFileOf = (value) => {
  const name = textOf(value).trim();

  return Object.prototype.hasOwnProperty.call(OVERLAYS, name)
    ? OVERLAYS[name]
    : null;
};

// COMPOSE_FILE with `file` last.
const withFileLast = (composeFile, separator, file) => {
  return `${composeFile}${composeFile.endsWith(separator) ? "" : separator}${file}`;
};

// COMPOSE_FILE with `file` just after the first docker-compose.yml it names, or else last.
const withFileAfterBase = (composeFile, separator, file) => {
  const entries = entriesOf(composeFile, separator);
  const base = entries.map(fileNameOf).indexOf(BASE_COMPOSE_FILE);

  if (base === -1) {
    return withFileLast(composeFile, separator, file);
  }

  return entries
    .slice(0, base + 1)
    .concat([file], entries.slice(base + 1))
    .join(separator);
};

/*
 * Pure: what WithConfig.sh hands Compose, for `values` (config.env's
 * settings over the environment, as it exports them) in a folder where
 * `isFile(name)` says which files are there:
 *
 *   composeFile     the COMPOSE_FILE Compose gets, or null for none, where
 *                   Compose reads docker-compose.yml and the first override
 *                   itself
 *   overlay         the overlay ONEUPTIME_COMPOSE_OVERLAY added, or null
 *   unknownOverlay  ONEUPTIME_COMPOSE_OVERLAY when it names no overlay, or
 *                   null
 *   override        the override file added at its end, or null
 *   read            the override files Compose reads
 *   named           whether COMPOSE_FILE names them itself
 *   notRead         the override files in the folder that Compose does not
 *                   read, as it reads one alone
 *   notes           the lines it writes to stderr for a docker compose
 *                   command that reads COMPOSE_FILE
 */
const composeFilesOf = (values, isFile) => {
  const given = values || {};
  const separator = textOf(given.COMPOSE_PATH_SEPARATOR) || ":";
  const present = OVERRIDE_FILES.filter((name) => {
    return Boolean(isFile && isFile(name));
  });
  const ownFile =
    textOf(given.COMPOSE_FILE).trim() === ""
      ? null
      : textOf(given.COMPOSE_FILE);
  const overlayName = textOf(given[OVERLAY_SETTING]).trim();
  const overlayFile = overlayFileOf(overlayName);
  const unknownOverlay =
    overlayFile === null && overlayName !== "" && overlayName !== NO_OVERLAY
      ? overlayName
      : null;
  let composeFile = ownFile;
  let overlay = null;
  let override = null;
  let named = [];
  let read;
  const notes = [];

  if (overlayFile !== null) {
    if (composeFile === null) {
      composeFile = `${BASE_COMPOSE_FILE}${separator}${overlayFile}`;
      overlay = overlayFile;
    } else if (
      entriesOf(composeFile, separator).map(fileNameOf).indexOf(overlayFile) ===
      -1
    ) {
      composeFile = withFileAfterBase(composeFile, separator, overlayFile);
      overlay = overlayFile;
    }
  }

  if (unknownOverlay !== null) {
    notes.push(
      `${OVERLAY_SETTING}=${unknownOverlay} names no overlay, so Compose runs without one: set it to ${Object.keys(OVERLAYS).join(", ")}, or to ${NO_OVERLAY}.`,
    );
  }

  if (composeFile === null) {
    read = present.slice(0, 1);
  } else {
    const names = entriesOf(composeFile, separator).map(fileNameOf);

    named = OVERRIDE_FILES.filter((name) => {
      return names.indexOf(name) !== -1;
    });

    if (named.length > 0) {
      read = named;
    } else if (present.length > 0) {
      override = present[0];
      composeFile = withFileLast(composeFile, separator, override);
      read = [override];

      // Said where it is COMPOSE_FILE's own list that leaves it out.
      if (ownFile !== null) {
        notes.push(
          `${override} is read too, after the files COMPOSE_FILE names.`,
        );
      }
    } else {
      read = [];
    }
  }

  return {
    composeFile: composeFile,
    overlay: overlay,
    unknownOverlay: unknownOverlay,
    override: override,
    read: read,
    named: named.length > 0,
    notRead: present.filter((name) => {
      return read.indexOf(name) === -1;
    }),
    notes: notes,
  };
};

// Whether `name` is a file in `cwd`, as `[ -f name ]` says there.
const isFileIn = (cwd, fileSystem) => {
  return (name) => {
    try {
      return (fileSystem || fs).statSync(path.join(cwd, name)).isFile();
    } catch (_error) {
      return false;
    }
  };
};

/*
 * Whether `.env` in `cwd` is a link to `configFile` there, as `oneuptime
 * init` makes it: what `[ -L .env ] && [ .env -ef config.env ]` says in
 * WithConfig.sh.
 */
const isEnvLinkTo = (cwd, configFile, fileSystem) => {
  const files = fileSystem || fs;

  try {
    const envFile = path.join(cwd, ".env");

    if (!files.lstatSync(envFile).isSymbolicLink()) {
      return false;
    }

    const linked = files.statSync(envFile);
    const config = files.statSync(path.resolve(cwd, configFile));

    return linked.dev === config.dev && linked.ino === config.ino;
  } catch (_error) {
    return false;
  }
};

/*
 * The environment Compose runs with under npm start, for `values` (the
 * environment with config.env's settings over it) in the folder `cwd`:
 * COMPOSE_FILE as WithConfig.sh sets it, and removed where it hands Compose
 * none; and, while .env is the link to config.env that `oneuptime init`
 * makes, COMPOSE_DISABLE_ENV_FILE, so Compose does not read config.env a
 * second time as its .env and stop on a line it reads otherwise (#14015).
 * `fileSystem` replaces fs for the tests.
 */
const composeEnvOf = (values, cwd, fileSystem) => {
  const files = composeFilesOf(values, isFileIn(cwd, fileSystem));
  const composeEnv = Object.assign({}, values);

  if (files.composeFile === null) {
    delete composeEnv.COMPOSE_FILE;
  } else {
    composeEnv.COMPOSE_FILE = files.composeFile;
  }

  const configFile = values.ONEUPTIME_CONFIG_FILE || "./config.env";

  if (isEnvLinkTo(cwd, configFile, fileSystem)) {
    composeEnv.COMPOSE_DISABLE_ENV_FILE = "true";
  }

  return composeEnv;
};

/*
 * Pure: npm start's line for override files Compose leaves out, from
 * composeFilesOf: Compose reads the override files COMPOSE_FILE names, or
 * else one alone, the first it finds. Preflight's findings: { level, message }.
 */
const overrideFindings = (files) => {
  const notRead = (files && files.notRead) || [];
  const read = (files && files.read) || [];

  if (notRead.length === 0 || read.length === 0) {
    return [];
  }

  const one = notRead.length === 1;
  const names = notRead.join(" and ");
  const kept = read.join(" and ");
  const it = one ? "it" : "them";

  return [
    {
      level: "warn",
      message: files.named
        ? `${names} ${one ? "is" : "are"} in this folder, but Compose does not read ${it}: COMPOSE_FILE names ${kept} instead. Name ${it} in COMPOSE_FILE too, or move what ${one ? "it holds" : "they hold"} into ${kept}.`
        : `${names} ${one ? "is" : "are"} in this folder, but Compose does not read ${it}: it reads one override file alone, ${kept}. Move what ${one ? "it holds" : "they hold"} into ${kept}, then remove ${it}.`,
    },
  ];
};

/*
 * Pure: npm start's line for an ONEUPTIME_COMPOSE_OVERLAY that names no
 * overlay, from composeFilesOf. Preflight's findings: { level, message }.
 */
const overlayFindings = (files) => {
  if (!files || files.unknownOverlay === null || !files.unknownOverlay) {
    return [];
  }

  return [
    {
      level: "warn",
      message: `${OVERLAY_SETTING}=${files.unknownOverlay} names no overlay, so OneUptime starts without one. Set it in config.env to ${Object.keys(OVERLAYS).join(", ")}, or to ${NO_OVERLAY}.`,
    },
  ];
};

module.exports = {
  BASE_COMPOSE_FILE,
  OVERRIDE_FILES,
  OVERLAY_SETTING,
  OVERLAYS,
  NO_OVERLAY,
  fileNameOf,
  overlayFileOf,
  composeFilesOf,
  isFileIn,
  composeEnvOf,
  isEnvLinkTo,
  overrideFindings,
  overlayFindings,
};
