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

/*
 * Pure: what WithConfig.sh hands Compose, for `values` (config.env's
 * settings over the environment, as it exports them) in a folder where
 * `isFile(name)` says which files are there:
 *
 *   composeFile  the COMPOSE_FILE Compose gets, or null for none, where
 *                Compose reads docker-compose.yml and the first override
 *                itself
 *   override     the override file added at its end, or null
 *   read         the override files Compose reads
 *   named        whether COMPOSE_FILE names them itself
 *   notRead      the override files in the folder that Compose does not
 *                read, as it reads one alone
 */
const composeFilesOf = (values, isFile) => {
  const given = values || {};
  const separator = textOf(given.COMPOSE_PATH_SEPARATOR) || ":";
  const present = OVERRIDE_FILES.filter((name) => {
    return Boolean(isFile && isFile(name));
  });
  let composeFile =
    textOf(given.COMPOSE_FILE).trim() === ""
      ? null
      : textOf(given.COMPOSE_FILE);
  let override = null;
  let named = [];
  let read;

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
      composeFile = `${composeFile}${composeFile.endsWith(separator) ? "" : separator}${override}`;
      read = [override];
    } else {
      read = [];
    }
  }

  return {
    composeFile: composeFile,
    override: override,
    read: read,
    named: named.length > 0,
    notRead: present.filter((name) => {
      return read.indexOf(name) === -1;
    }),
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
 * The environment Compose runs with under npm start, for `values` (the
 * environment with config.env's settings over it) in the folder `cwd`:
 * COMPOSE_FILE as WithConfig.sh sets it, and removed where it hands Compose
 * none. `fileSystem` replaces fs for the tests.
 */
const composeEnvOf = (values, cwd, fileSystem) => {
  const files = composeFilesOf(values, isFileIn(cwd, fileSystem));
  const composeEnv = Object.assign({}, values);

  if (files.composeFile === null) {
    delete composeEnv.COMPOSE_FILE;
  } else {
    composeEnv.COMPOSE_FILE = files.composeFile;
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

module.exports = {
  BASE_COMPOSE_FILE,
  OVERRIDE_FILES,
  fileNameOf,
  composeFilesOf,
  isFileIn,
  composeEnvOf,
  overrideFindings,
};
