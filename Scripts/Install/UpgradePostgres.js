// Moves the PostgreSQL that Docker Compose runs to a newer major version,
// with its data: npm run upgrade-postgres (#12893).

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const { setSetting } = require("./EditConfig");
const { rewriteConfig, notWrittenReasonOf } = require("./WriteConfig");
const { ok, warn, stop } = require("./StartOutput");

/*
 * WHY
 *
 * A PostgreSQL data directory belongs to the major version that made it:
 * PostgreSQL 17 does not start on what PostgreSQL 15 wrote. Docker Compose
 * ran postgres:15 from 7.0.738, so the data of every install made before
 * POSTGRES_VERSION is in 15's format, and PostgreSQL 15 gets its last fix
 * on 11 November 2027 (packages/Common/Types/Datastore/SupportedVersions.ts,
 * which OneUptime Health warns from). A new image tag on that volume does
 * not move it: PostgreSQL refuses to start.
 *
 * HOW
 *
 * Nothing the install runs on changes until the new major version holds
 * every row:
 *
 *   1. it checks, and stops before it touches anything when a check fails:
 *      the PostgreSQL OneUptime uses is the one Docker Compose runs; it runs
 *      an older major version than TARGET_VERSION; the new one's volume
 *      (postgres-17) is declared and does not exist yet; its image is here
 *      or can be pulled; and the backups folder can be written to;
 *   2. it stops OneUptime, and starts PostgreSQL alone;
 *   3. it counts the rows of every table, and dumps the database with the
 *      major version that runs it (pg_dump --format=custom), into the
 *      backups folder;
 *   4. it stops that PostgreSQL, and starts the new major version on the
 *      new volume, which starts empty;
 *   5. it restores the dump into it, analyzes it, and counts the rows again;
 *   6. when every table holds as many rows as before, it sets
 *      POSTGRES_VERSION and POSTGRES_VOLUME in config.env, and npm start
 *      then starts OneUptime on the new one.
 *
 * When a step after the first fails, it removes the new volume, starts
 * OneUptime again on the old one, which nothing wrote to and config.env
 * still names, and ends with an error. After a move, the old volume stays
 * until the operator removes it, and so does the dump.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

const CONFIG_FILE = "config.env";

// The compose service, as docker-compose.base.yml names it.
const SERVICE = "postgres";

/*
 * What a config.env without them runs, as docker-compose.base.yml reads
 * them: every release before POSTGRES_VERSION ran postgres:15 on the
 * postgres volume.
 */
const DEFAULT_VERSION = "15";
const DEFAULT_VOLUME = "postgres";

// The major version it moves to: config.example.env's POSTGRES_VERSION.
const TARGET_VERSION = "17";

// The volume a major version's data goes to, as docker-compose.base.yml declares it.
const volumeFor = (version) => {
  return `${DEFAULT_VOLUME}-${version}`;
};

// A command that should answer at once; and the dump and the restore, which take as long as the data.
const SHORT_TIMEOUT_MS = 10 * 60 * 1000;
const LONG_TIMEOUT_MS = 24 * 60 * 60 * 1000;

// How long a PostgreSQL that starts gets before it answers: 150 tries, 2 seconds apart.
const READY_TRIES = 150;
const READY_PAUSE_SECONDS = 2;

// At most this many tables are named where the counts differ.
const MAX_TABLES_NAMED = 5;

/*
 * Every table and its exact number of rows, one "schema.table|rows" line
 * each, in the order of their names. query_to_xml counts each table in one
 * statement, so no table's name is ever put into a command line.
 */
const COUNT_ROWS_QUERY = [
  "SELECT n.nspname || '.' || c.relname || '|' ||",
  "(xpath('/row/count/text()', query_to_xml(format('SELECT count(*) FROM %I.%I', n.nspname, c.relname), false, true, '')))[1]::text",
  "FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace",
  "WHERE c.relkind = 'r' AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'",
  "ORDER BY 1",
].join(" ");

/*
 * restore.sh's own flags for a database it restores into (#12896): what
 * the dump holds belongs to the user OneUptime connects as, which the new
 * PostgreSQL makes from config.env as it starts, and the first error stops
 * the restore.
 */
const RESTORE_FLAGS = [
  "--no-owner",
  "--no-acl",
  "--no-comments",
  "--no-publications",
  "--no-subscriptions",
  "--no-security-labels",
  "--exit-on-error",
];

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// What a command said on its error output, on one line, or why it did not run.
const errorOf = (result) => {
  if (!result) {
    return "it did not run";
  }

  if (result.error) {
    return String(result.error.message || result.error);
  }

  const said = String(result.stderr || result.stdout || "")
    .split("\n")
    .map((text) => {
      return text.trim();
    })
    .filter(Boolean);

  return said.length > 0
    ? said.slice(-3).join(" ")
    : `it ended with exit code ${result.status}`;
};

/*
 * Runs a command, its output read as text. `options.stdinFile` hands it a
 * file as its input, and `options.stdoutFile` writes its output to one, as
 * the dump and the restore do.
 */
const defaultRunCommand = (command, args, options) => {
  const descriptors = [];

  try {
    const stdin = options.stdinFile
      ? fs.openSync(options.stdinFile, "r")
      : "ignore";
    if (typeof stdin === "number") {
      descriptors.push(stdin);
    }

    const stdout = options.stdoutFile
      ? fs.openSync(options.stdoutFile, "w", 0o600)
      : "pipe";
    if (typeof stdout === "number") {
      try {
        fs.fchmodSync(stdout, 0o600);
      } catch (_error) {
        // Non-POSIX filesystems ignore chmod.
      }
      descriptors.push(stdout);
    }

    return spawnSync(command, args, {
      cwd: options.cwd,
      env: options.env,
      encoding: "utf8",
      stdio: [stdin, stdout, "pipe"],
      timeout: options.timeout || SHORT_TIMEOUT_MS,
      maxBuffer: 64 * 1024 * 1024,
    });
  } catch (error) {
    return { status: null, error: error, stdout: "", stderr: "" };
  } finally {
    for (const descriptor of descriptors) {
      try {
        fs.closeSync(descriptor);
      } catch (_error) {
        // Closed already.
      }
    }
  }
};

const defaultSleep = (seconds) => {
  spawnSync("sleep", [String(seconds)]);
};

// A major version as a number: "15", "15.10", "17beta1" -> 15, 15, 17; null for none.
const majorOf = (version) => {
  const found = /^\s*(\d+)/.exec(String(version || ""));

  return found ? Number(found[1]) : null;
};

/*
 * Whether config.env points OneUptime at the PostgreSQL Docker Compose
 * runs: DATABASE_HOST is postgres, or pgbouncer pooling onto postgres
 * (docker-compose.scale.yml).
 */
const usesBundledPostgres = (settings) => {
  const host = String(settings.get("DATABASE_HOST") || SERVICE)
    .trim()
    .toLowerCase();

  if (host === SERVICE) {
    return true;
  }

  if (host === "pgbouncer") {
    const backend = String(settings.get("PGBOUNCER_BACKEND_HOST") || SERVICE)
      .trim()
      .toLowerCase();

    return backend === SERVICE;
  }

  return false;
};

// The environment Docker Compose runs with under npm start, as WithConfig.sh exports config.env over it.
const composeEnvOf = (env, settings, overrides) => {
  const composeEnv = Object.assign({}, env);

  for (const [key, value] of settings) {
    composeEnv[key] = value;
  }

  return Object.assign(composeEnv, overrides || {});
};

// Rows by table, from COUNT_ROWS_QUERY's answer.
const rowCountsOf = (output) => {
  const counts = new Map();

  for (const line of String(output || "").split("\n")) {
    const text = line.trim();
    const bar = text.lastIndexOf("|");

    if (bar > 0) {
      counts.set(text.slice(0, bar), Number(text.slice(bar + 1)));
    }
  }

  return counts;
};

/*
 * The tables whose rows differ between two rowCountsOf, as
 * "table: 12 before, 10 after", the first MAX_TABLES_NAMED of them, and
 * how many there are.
 */
const rowCountDifferences = (before, after) => {
  const differences = [];

  for (const [table, rows] of before) {
    const now = after.has(table) ? after.get(table) : null;

    if (now !== rows) {
      differences.push(
        `${table}: ${rows} before, ${now === null ? "missing" : now} after`,
      );
    }
  }

  for (const table of after.keys()) {
    if (!before.has(table)) {
      differences.push(`${table}: not there before`);
    }
  }

  return differences;
};

// The folder backup.sh writes to: DATABASE_BACKUP_DIRECTORY, as backup.sh resolves it.
const backupFolderOf = (cwd, settings, fileSystem) => {
  const configured = String(settings.get("DATABASE_BACKUP_DIRECTORY") || "")
    .trim()
    .replace(/^["']|["']$/g, "");

  if (!configured) {
    return path.join(cwd, "Backups");
  }

  // The stock "/Backups" of older config.env files, when no /Backups is at the server's root.
  if (configured === "/Backups" && !fileSystem.existsSync("/Backups")) {
    return path.join(cwd, "Backups");
  }

  return path.resolve(cwd, configured);
};

// "2026-12-04T0215Z", for the dump's name.
const stampOf = (date) => {
  return date
    .toISOString()
    .replace(/:\d\d\.\d+Z$/, "Z")
    .replace(/:/g, "");
};

/*
 * Moves the PostgreSQL Docker Compose runs to TARGET_VERSION. Returns the
 * exit code: 0 when it moved, or there was nothing to move; 1 when it
 * changed nothing, having stopped at a check or put the old one back.
 */
const upgradePostgres = (given) => {
  const options = given || {};
  const cwd = options.cwd || process.cwd();
  const env = options.env || process.env;
  const fileSystem = options.fileSystem || fs;
  const runCommand = options.runCommand || defaultRunCommand;
  const sleep = options.sleep || defaultSleep;
  const log = options.log || console.log;
  const now = options.now || new Date();
  const configPath = path.join(cwd, CONFIG_FILE);

  if (!fileSystem.existsSync(configPath)) {
    log(
      stop(
        "There is no config.env in this folder, so there is no OneUptime here to move. Run npm run upgrade-postgres in the oneuptime folder.",
      ),
    );
    return 1;
  }

  const contents = fileSystem.readFileSync(configPath, "utf8");
  const settings = readSettings(contents);
  const fromVersion = settings.get("POSTGRES_VERSION") || DEFAULT_VERSION;
  const fromVolume = settings.get("POSTGRES_VOLUME") || DEFAULT_VOLUME;
  const toVersion = TARGET_VERSION;
  const toVolume = volumeFor(toVersion);
  const user = settings.get("DATABASE_USERNAME") || "postgres";
  const database = settings.get("DATABASE_NAME") || "oneuptimedb";

  const runCompose = (args, extra) => {
    const more = extra || {};

    return runCommand("docker", ["compose"].concat(args), {
      cwd: cwd,
      env: composeEnvOf(env, settings, more.overrides),
      timeout: more.timeout,
      stdinFile: more.stdinFile,
      stdoutFile: more.stdoutFile,
    });
  };

  const NEW = { POSTGRES_VERSION: toVersion, POSTGRES_VOLUME: toVolume };

  // 1. The checks, before anything changes.
  if (!usesBundledPostgres(settings)) {
    log(
      stop(
        `config.env points OneUptime at a PostgreSQL of your own (DATABASE_HOST=${settings.get("DATABASE_HOST")}), not the one Docker Compose runs. Move yours to PostgreSQL ${toVersion} the way its provider says. Nothing changed.`,
      ),
    );
    return 1;
  }

  const fromMajor = majorOf(fromVersion);

  if (fromMajor === null) {
    log(
      stop(
        `POSTGRES_VERSION in config.env is ${fromVersion}, which names no major version of PostgreSQL. Set it to the one your data was made by, such as ${DEFAULT_VERSION}, and run npm run upgrade-postgres again. Nothing changed.`,
      ),
    );
    return 1;
  }

  if (fromMajor >= Number(toVersion)) {
    log(
      ok(
        `OneUptime's PostgreSQL runs ${fromVersion} (POSTGRES_VERSION in config.env), so there is nothing to move.`,
      ),
    );
    return 0;
  }

  const rendered = runCompose(["config", "--format", "json"], {
    overrides: NEW,
  });
  let project = null;

  try {
    project = succeeded(rendered) ? JSON.parse(rendered.stdout) : null;
  } catch (_error) {
    project = null;
  }

  if (!project || !project.volumes) {
    log(
      stop(
        `Docker Compose could not read this folder's compose files: ${errorOf(rendered)}. Nothing changed.`,
      ),
    );
    return 1;
  }

  const volumeName = (key) => {
    const volume = project.volumes[key];

    return (volume && volume.name) || `${project.name || "oneuptime"}_${key}`;
  };

  if (!project.volumes[toVolume]) {
    log(
      stop(
        `This release's compose files declare no ${toVolume} volume for PostgreSQL ${toVersion}: run npm run update first, then npm run upgrade-postgres. Nothing changed.`,
      ),
    );
    return 1;
  }

  const oldVolume = volumeName(fromVolume);
  const newVolume = volumeName(toVolume);

  if (
    succeeded(
      runCommand("docker", ["volume", "inspect", newVolume], {
        cwd: cwd,
        env: env,
      }),
    )
  ) {
    log(
      stop(
        `The volume ${newVolume} is there already, from a move that did not finish. Nothing in it is in use: remove it with docker volume rm ${newVolume}, then run npm run upgrade-postgres again. Nothing changed.`,
      ),
    );
    return 1;
  }

  // The new major version's image: one loaded by hand, on a server with no way to the internet, does.
  const service = project.services && project.services[SERVICE];
  const image = (service && service.image) || `postgres:${toVersion}`;

  if (
    !succeeded(
      runCommand("docker", ["image", "inspect", image], { cwd: cwd, env: env }),
    )
  ) {
    log(ok(`Pulling ${image}.`));

    const pulled = runCommand("docker", ["pull", image], {
      cwd: cwd,
      env: env,
      timeout: LONG_TIMEOUT_MS,
    });

    if (!succeeded(pulled)) {
      log(
        stop(
          `Docker could not pull ${image}: ${errorOf(pulled)}. On a server with no way to the internet, load the image with docker load first. Nothing changed.`,
        ),
      );
      return 1;
    }
  }

  const backupFolder = backupFolderOf(cwd, settings, fileSystem);
  const dumpFile = path.join(
    backupFolder,
    `postgres-${fromMajor}-before-${toVersion}-${stampOf(now)}.dump`,
  );

  try {
    fileSystem.mkdirSync(backupFolder, { recursive: true, mode: 0o700 });
    if (typeof fileSystem.chmodSync === "function") {
      try {
        fileSystem.chmodSync(backupFolder, 0o700);
      } catch (_chmodError) {
        // Non-POSIX filesystems ignore chmod.
      }
    }
  } catch (error) {
    log(
      stop(
        `The dump goes to ${backupFolder}, which could not be made: ${error.message}. Set DATABASE_BACKUP_DIRECTORY in config.env to a folder with room for the database. Nothing changed.`,
      ),
    );
    return 1;
  }

  const psql = (sql, overrides) => {
    return runCompose(
      [
        "exec",
        "-T",
        SERVICE,
        "psql",
        "-X",
        "-v",
        "ON_ERROR_STOP=1",
        "--no-align",
        "--tuples-only",
        "-U",
        user,
        "-d",
        database,
        "-c",
        sql,
      ],
      { overrides: overrides, timeout: LONG_TIMEOUT_MS },
    );
  };

  // Whether the PostgreSQL the compose service runs now answers, given READY_TRIES.
  const waitForPostgres = (overrides) => {
    for (let tries = 0; tries < READY_TRIES; tries += 1) {
      const ready = runCompose(
        [
          "exec",
          "-T",
          SERVICE,
          "pg_isready",
          "-h",
          "127.0.0.1",
          "-p",
          "5432",
          "-U",
          user,
          "-d",
          database,
        ],
        { overrides: overrides },
      );

      if (succeeded(ready)) {
        return true;
      }

      sleep(READY_PAUSE_SECONDS);
    }

    return false;
  };

  /*
   * Puts back what ran: removes the new PostgreSQL and its volume, then
   * starts every container again on the old one, as config.env names it.
   */
  const putBack = (why) => {
    log(stop(why));
    log(warn(`Putting PostgreSQL ${fromVersion} back, on ${oldVolume}.`));

    runCompose(["rm", "--stop", "--force", SERVICE], { overrides: NEW });

    const removed = runCommand("docker", ["volume", "rm", newVolume], {
      cwd: cwd,
      env: env,
    });
    const restarted =
      succeeded(runCompose(["up", "-d", "--no-deps", SERVICE])) &&
      succeeded(runCompose(["start"]));

    if (!succeeded(removed)) {
      log(
        warn(
          `The volume ${newVolume} could not be removed: ${errorOf(removed)}. Remove it with docker volume rm ${newVolume} before you run npm run upgrade-postgres again.`,
        ),
      );
    }

    log(
      restarted
        ? stop(
            `Nothing changed: OneUptime runs on PostgreSQL ${fromVersion} and the ${oldVolume} volume again, as config.env says. The dump stays in ${dumpFile}.`,
          )
        : stop(
            `Nothing changed in the ${oldVolume} volume or config.env, but Docker Compose could not start OneUptime again: run npm start.`,
          ),
    );

    return 1;
  };

  // 2. OneUptime stops, and the PostgreSQL it ran on starts alone.
  log(ok("Stopping OneUptime: it is down until PostgreSQL has moved."));

  const stopped = runCompose(["stop"], { timeout: LONG_TIMEOUT_MS });

  if (!succeeded(stopped)) {
    runCompose(["start"]);
    log(
      stop(
        `Docker Compose could not stop OneUptime: ${errorOf(stopped)}. Nothing changed.`,
      ),
    );
    return 1;
  }

  if (
    !succeeded(runCompose(["up", "-d", "--no-deps", SERVICE])) ||
    !waitForPostgres()
  ) {
    runCompose(["start"]);
    log(
      stop(
        `PostgreSQL ${fromVersion} did not start on its own: npm run logs -- postgres says why. Nothing changed.`,
      ),
    );
    return 1;
  }

  // The data's own version: an override file of the operator's could name another image.
  const said = psql("SHOW server_version");
  const runningMajor = succeeded(said) ? majorOf(said.stdout) : null;

  if (runningMajor === null || runningMajor >= Number(toVersion)) {
    runCompose(["start"]);
    log(
      runningMajor === null
        ? stop(
            `PostgreSQL did not say its version: ${errorOf(said)}. Nothing changed.`,
          )
        : stop(
            `The PostgreSQL that runs is ${String(said.stdout).trim()}, not the ${fromVersion} config.env names, so there is nothing to move. Set POSTGRES_VERSION in config.env to ${runningMajor}. Nothing changed.`,
          ),
    );
    return 1;
  }

  // 3. The rows, and the dump, by the major version that made the data.
  const countedBefore = psql(COUNT_ROWS_QUERY);

  if (!succeeded(countedBefore)) {
    runCompose(["start"]);
    log(
      stop(
        `The rows of PostgreSQL ${runningMajor} could not be counted: ${errorOf(countedBefore)}. Nothing changed.`,
      ),
    );
    return 1;
  }

  const before = rowCountsOf(countedBefore.stdout);

  log(
    ok(
      `Dumping ${before.size} tables with PostgreSQL ${runningMajor} to ${dumpFile}.`,
    ),
  );

  const dumped = runCompose(
    [
      "exec",
      "-T",
      SERVICE,
      "pg_dump",
      "--format=custom",
      "-U",
      user,
      "-d",
      database,
    ],
    { timeout: LONG_TIMEOUT_MS, stdoutFile: dumpFile },
  );

  let dumpSize = 0;

  try {
    dumpSize = fileSystem.statSync(dumpFile).size;
  } catch (_error) {
    dumpSize = 0;
  }

  if (!succeeded(dumped) || dumpSize === 0) {
    runCompose(["start"]);
    log(
      stop(
        `pg_dump could not dump the database: ${errorOf(dumped)}. A disk too full for the dump is the usual reason. Nothing changed.`,
      ),
    );
    return 1;
  }

  // 4. The new major version, on a volume of its own.
  log(
    ok(
      `Starting PostgreSQL ${toVersion} on a new volume, ${newVolume}. ${oldVolume} stays as it is.`,
    ),
  );

  const oldStopped = runCompose(["stop", SERVICE], {
    timeout: LONG_TIMEOUT_MS,
  });

  if (!succeeded(oldStopped)) {
    runCompose(["start"]);
    log(
      stop(
        `PostgreSQL ${runningMajor} could not be stopped: ${errorOf(oldStopped)}. Nothing changed.`,
      ),
    );
    return 1;
  }

  if (
    !succeeded(
      runCompose(["up", "-d", "--no-deps", SERVICE], { overrides: NEW }),
    ) ||
    !waitForPostgres(NEW)
  ) {
    return putBack(`PostgreSQL ${toVersion} did not start.`);
  }

  // 5. The dump, restored into it, and the rows counted again.
  log(ok(`Restoring the dump into PostgreSQL ${toVersion}.`));

  const restored = runCompose(
    ["exec", "-T", SERVICE, "pg_restore"]
      .concat(RESTORE_FLAGS)
      .concat(["-U", user, "-d", database]),
    { overrides: NEW, timeout: LONG_TIMEOUT_MS, stdinFile: dumpFile },
  );

  if (!succeeded(restored)) {
    return putBack(
      `pg_restore could not restore the dump: ${errorOf(restored)}.`,
    );
  }

  const analyzed = psql("ANALYZE", NEW);

  if (!succeeded(analyzed)) {
    log(
      warn(
        `ANALYZE did not finish (${errorOf(analyzed)}): PostgreSQL ${toVersion} plans queries without statistics until autovacuum has made them.`,
      ),
    );
  }

  const countedAfter = psql(COUNT_ROWS_QUERY, NEW);

  if (!succeeded(countedAfter)) {
    return putBack(
      `The rows of PostgreSQL ${toVersion} could not be counted: ${errorOf(countedAfter)}.`,
    );
  }

  const differences = rowCountDifferences(
    before,
    rowCountsOf(countedAfter.stdout),
  );

  if (differences.length > 0) {
    return putBack(
      `PostgreSQL ${toVersion} holds other rows than ${runningMajor} did, in ${differences.length} tables: ${differences.slice(0, MAX_TABLES_NAMED).join("; ")}.`,
    );
  }

  // 6. config.env names the new one, which npm start starts OneUptime on.
  let moved = setSetting(contents, "POSTGRES_VERSION", toVersion);
  moved = setSetting(moved, "POSTGRES_VOLUME", toVolume);

  /*
   * After a copy of it, whole or not at all (WriteConfig.js, #13029): the
   * copy names the PostgreSQL that ran until now, should it be wanted back.
   */
  let written;

  try {
    written = rewriteConfig(configPath, moved, { fileSystem: fileSystem });
  } catch (error) {
    return putBack(
      `config.env could not be written, so it is as it was: ${notWrittenReasonOf(error)}.`,
    );
  }

  log(
    ok(
      `PostgreSQL ${toVersion} holds every row of the ${before.size} tables. config.env says POSTGRES_VERSION=${toVersion} and POSTGRES_VOLUME=${toVolume}, and npm start starts OneUptime on it. ${path.basename(written.backupPath)} holds config.env as it was before.`,
    ),
  );
  log(
    warn(
      `PostgreSQL ${runningMajor}'s data stays in the ${oldVolume} volume, and the dump in ${dumpFile}. Once OneUptime works on ${toVersion}, remove the volume with docker volume rm ${oldVolume}.`,
    ),
  );

  return 0;
};

/*
 * Run as a script by npm run upgrade-postgres, from the repository's root.
 * Requiring it, as Tests/Ops/UpgradePostgres.test.js does, only exports.
 */
if (require.main === module) {
  process.exitCode = upgradePostgres({});
}

module.exports = {
  DEFAULT_VERSION,
  DEFAULT_VOLUME,
  TARGET_VERSION,
  COUNT_ROWS_QUERY,
  RESTORE_FLAGS,
  volumeFor,
  majorOf,
  usesBundledPostgres,
  rowCountsOf,
  rowCountDifferences,
  backupFolderOf,
  stampOf,
  upgradePostgres,
};
