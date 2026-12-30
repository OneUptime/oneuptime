"use strict";

/**
 * backup.sh / restore.sh coherence.
 *
 * backup.sh used to write two uncompressed artifacts per run — db-DD.sql
 * (--format=plain, which pg_restore cannot read at all) and db-DD.tar — while
 * restore.sh fed pg_restore a file named by DATABASE_RESTORE_FILENAME, whose
 * shipped default is db-31.backup. Nothing ever produced a .backup file, so on
 * a stock install the restore path failed on a missing file.
 *
 * backup.sh now emits a single custom-format (-Fc) dump, named for when it
 * was made and the OneUptime that made it (#12903):
 * db-2026-12-04T0215Z-v18.3.0.backup. It used to be named for the day of the
 * month (db-DD.backup), which kept 31 dumps by accident, and restore.sh's
 * default, db-31.backup, could be two months old; now restore.sh restores
 * the newest one unless told which. These tests pin the flags AND assert
 * end-to-end that the name backup.sh writes is the name restore.sh reads, so
 * the pair cannot drift apart again.
 *
 * restore.sh used to pg_restore --clean --if-exists into the live database,
 * which left a mix of two points in time once a newer release had added a
 * table. It now restores into a new database and switches OneUptime to it
 * (#12896): the tests below run each step with Docker stubbed, and
 * RestoreRuntime.test.js runs it against a real PostgreSQL.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { execFileSync, spawnSync } = require("child_process");
const { copyBackupScriptFiles } = require("./Utils/BackupScriptFiles");
const { encrypt } = require("./Utils/StoredCredential");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const BACKUP_PATH = path.join(REPO_ROOT, "backup.sh");
const RESTORE_PATH = path.join(REPO_ROOT, "restore.sh");
const DUMPS_LIBRARY_PATH = path.join(
  REPO_ROOT,
  "Scripts",
  "Install",
  "BackupDumps.sh",
);
const CLEAR_CACHES_PATH = path.join(
  REPO_ROOT,
  "Scripts",
  "Install",
  "ClearPermissionCaches.sh",
);
const OFFSITE_LIBRARY_PATH = path.join(
  REPO_ROOT,
  "Scripts",
  "Install",
  "BackupOffsite.sh",
);
const CLICKHOUSE_LIBRARY_PATH = path.join(
  REPO_ROOT,
  "Scripts",
  "Install",
  "BackupClickhouse.sh",
);
const VERIFY_LIBRARY_PATH = path.join(
  REPO_ROOT,
  "Scripts",
  "Install",
  "BackupVerify.sh",
);
const CONFIG_EXAMPLE_PATH = path.join(REPO_ROOT, "config.example.env");

/*
 * The environment the scripts start in: this process's, without the settings
 * config.env holds, nor the older REDIS_* names the scripts still read for
 * Valkey's. A shell that exports them (a test Valkey's VALKEY_HOST or
 * REDIS_HOST, say) would otherwise outrank the config.env each test writes,
 * and restore.sh would look for Valkey outside Docker Compose.
 */
const SETTING_NAMES = new Set(
  fs
    .readFileSync(CONFIG_EXAMPLE_PATH, "utf8")
    .split("\n")
    .map((line) => {
      const match = /^\s*#?\s*([A-Z][A-Z0-9_]*)=/.exec(line);
      return match ? match[1] : null;
    })
    .filter(Boolean),
);

function inheritedEnvironment() {
  const environment = {};
  for (const [name, value] of Object.entries(process.env)) {
    if (!SETTING_NAMES.has(name) && !name.startsWith("REDIS_")) {
      environment[name] = value;
    }
  }
  return environment;
}

const CONTAINER_DATA_DIR = "/var/lib/postgresql/data";

// The restore itself, as against pg_restore --list, which only reads the backup (#12896).
const RESTORE_INTO = /\/usr\/bin\/pg_restore --no-owner\b/;

/*
 * A dump's name (#12903): db-<when it started, in UTC>Z-v<the OneUptime that
 * made it>.backup.
 */
const DATED_DUMP_NAME =
  /^db-(\d{4})-(\d{2})-(\d{2})T(\d{2})(\d{2})Z-v([0-9A-Za-z][0-9A-Za-z._+-]*)\.backup$/;

/*
 * Text as a RegExp literal: every character a pattern reads as syntax,
 * backslashes included, as Common's escapeRegExp does: these plain
 * JavaScript tests cannot import it.
 */
function escapeRegExp(text) {
  return text.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
}

/** The name backup.sh gives a dump made at `date` by OneUptime `version`. */
function dumpName(date, version) {
  const stamp = date.toISOString();
  return `db-${stamp.slice(0, 10)}T${stamp.slice(11, 13)}${stamp.slice(14, 16)}Z-v${version || "unknown"}.backup`;
}

/** The same day for all tests of this file, also when they run over midnight. */
const TODAY = new Date();

/** Noon, UTC, `days` days before today's date in UTC. */
function daysAgo(days) {
  return new Date(
    Date.UTC(
      TODAY.getUTCFullYear(),
      TODAY.getUTCMonth(),
      TODAY.getUTCDate() - days,
      12,
      0,
    ),
  );
}

/** Days from 1970-01-01 to the UTC date of a dated dump's name. */
function dayOfDump(name) {
  const match = DATED_DUMP_NAME.exec(name);
  return Math.floor(
    Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])) /
      86400000,
  );
}

function read(filePath) {
  return fs.readFileSync(filePath, "utf8");
}

/** Strips full-line `#` comments so assertions never match documentation prose. */
function executableLines(source) {
  return source
    .split("\n")
    .filter((line) => {
      return !/^\s*#/.test(line);
    })
    .join("\n");
}

function readEnvExample(name) {
  const line = read(CONFIG_EXAMPLE_PATH)
    .split("\n")
    .find((candidate) => {
      return candidate.startsWith(`${name}=`);
    });
  return line === undefined ? undefined : line.slice(name.length + 1).trim();
}

/**
 * Matches a `--file=` argument. The alternation is needed because the path
 * can hold a command substitution with a space in it, so a plain `\S+`
 * would stop at the space.
 */
const FILE_ARGUMENT = /--file=((?:\$\([^)]*\)|\S)+)/;

/*
 * The dump's name, worked out once before pg_dump runs (#7026): a backup
 * that runs past midnight is written, measured and reported under one name.
 */
const FILE_NAME_ASSIGNMENT = /^BACKUP_FILE_NAME=(.+)$/gm;

const backupSource = read(BACKUP_PATH);
const restoreSource = read(RESTORE_PATH);
const backupCode = executableLines(backupSource);
const restoreCode = executableLines(restoreSource);

describe("backup.sh", () => {
  test("runs pg_dump exactly once", () => {
    // The run itself; the lines that say how it went name it in words.
    const invocations = backupCode.match(/\/usr\/bin\/pg_dump\b/g) || [];
    expect(invocations).toHaveLength(1);
    expect(
      backupCode.split("\n").filter((line) => {
        return /\bpg_dump\b/.test(line) && !/^\s*echo /.test(line);
      }),
    ).toHaveLength(1);
  });

  test("dumps in custom format", () => {
    expect(backupCode).toMatch(/pg_dump[^\n]*(--format=custom|-Fc)\b/);
  });

  test("no longer emits the plain-SQL or tar dumps", () => {
    expect(backupCode).not.toMatch(/--format=plain/);
    expect(backupCode).not.toMatch(/--format=tar/);
    expect(backupCode).not.toMatch(/\.sql\b/);
    expect(backupCode).not.toMatch(/\.tar\b/);
  });

  test("writes exactly one artifact, into the mounted data directory, named once", () => {
    const files = backupCode.match(new RegExp(FILE_ARGUMENT.source, "g")) || [];
    expect(files).toHaveLength(1);
    // Written as <name>.partial, and renamed once it is a dump (#12903).
    expect(files[0]).toBe(
      `--file="${CONTAINER_DATA_DIR}/$BACKUP_PARTIAL_NAME"`,
    );
    expect(backupCode).toContain(
      'BACKUP_PARTIAL_NAME="$BACKUP_FILE_NAME.partial"',
    );

    // When it starts and the version that makes it are read once, before pg_dump runs.
    expect(backupCode.match(FILE_NAME_ASSIGNMENT)).toEqual([
      'BACKUP_FILE_NAME="$(backup_dump_name "$(backup_dump_now)" "$(backup_dumps_installed_version)")"',
    ]);
    expect(backupCode).not.toMatch(/\$\(date \+%d\)/);
  });

  test("does not pass --clean/--create, which pg_dump ignores for archive formats", () => {
    // Passing them here would be a silent no-op. restore.sh restores into a
    // new, empty database instead, where there is nothing to drop (#12896).
    expect(backupCode).not.toMatch(/pg_dump[^\n]*--clean\b/);
    expect(backupCode).not.toMatch(/pg_dump[^\n]*--create\b/);
  });

  test("still dumps ownership and ACLs (no --no-owner / --no-acl regression)", () => {
    expect(backupCode).not.toMatch(/--no-owner\b/);
    expect(backupCode).not.toMatch(/--no-acl\b/);
    expect(backupCode).not.toMatch(/--no-privileges\b/);
  });

  test("names the dump for when it started, in UTC, and the OneUptime the app runs (#12903)", () => {
    const before = Date.now();
    const run = runScript(BACKUP_PATH, { env: { STUB_APP_VERSION: "18.3.0" } });
    const name = path.posix.basename(run.nodeArguments[2]);
    const match = DATED_DUMP_NAME.exec(name);

    expect(run.status).toBe(0);
    expect(match).not.toBeNull();
    expect(match[6]).toBe("18.3.0");
    expect(run.backups).toContain(name);

    // Read from the clock, in UTC, to the minute.
    const made = Date.UTC(
      Number(match[1]),
      Number(match[2]) - 1,
      Number(match[3]),
      Number(match[4]),
      Number(match[5]),
    );
    expect(made).toBeGreaterThanOrEqual(before - 60 * 1000);
    expect(made).toBeLessThanOrEqual(Date.now());
  });

  test("names it for package.json's version when the app is not running, and unknown when nothing says", () => {
    const fromPackage = runScript(BACKUP_PATH, {
      files: {
        "package.json": '{\n  "name": "x",\n  "version": "18.2.1"\n}\n',
      },
    });
    const unknown = runScript(BACKUP_PATH);

    expect(path.posix.basename(fromPackage.nodeArguments[2])).toMatch(
      /Z-v18\.2\.1\.backup$/,
    );
    expect(path.posix.basename(unknown.nodeArguments[2])).toMatch(
      /Z-vunknown\.backup$/,
    );
  });

  test("leaves no dump-named file behind when pg_dump fails half way", () => {
    const run = runScript(BACKUP_PATH, {
      env: { STUB_DUMP: "fail-after-writing" },
    });

    expect(run.status).toBe(1);
    expect(run.backups).toEqual([]);
  });

  test("still reads the DATABASE_BACKUP_* connection settings", () => {
    for (const variable of [
      "DATABASE_BACKUP_USERNAME",
      "DATABASE_BACKUP_PASSWORD",
      "DATABASE_BACKUP_HOST",
      "DATABASE_BACKUP_PORT",
      "DATABASE_BACKUP_NAME",
      "DATABASE_BACKUP_DIRECTORY",
    ]) {
      expect(backupCode).toContain(variable);
    }
  });
});

describe("restore.sh", () => {
  test("restores with pg_restore; psql only makes, renames and drops databases (#12896)", () => {
    expect(restoreCode).toMatch(RESTORE_INTO);
    // One psql, restore_psql's, which runs statements and never reads a dump.
    expect(restoreCode.match(/\/usr\/bin\/psql\b/g)).toHaveLength(1);
    expect(restoreCode).not.toMatch(/psql\b[^\n]*(--file\b|\s-f\s)/);
  });

  test("restores into a new, empty database as the Enterprise restore does, never --clean into the live one (#12896)", () => {
    const restore = restoreCode.split("\n").find((line) => {
      return RESTORE_INTO.test(line);
    });

    expect(restoreCode).not.toMatch(/--clean\b/);
    expect(restoreCode).not.toMatch(/--if-exists\b/);
    for (const option of [
      "--no-owner",
      "--no-acl",
      "--no-comments",
      "--no-publications",
      "--no-subscriptions",
      "--no-security-labels",
      "--exit-on-error",
    ]) {
      expect(restore).toContain(option);
    }
    expect(restore).toContain('/$RESTORED_DATABASE" ');
  });

  test("reads the artifact out of the same container directory backup.sh writes to", () => {
    expect(restoreCode).toContain(`${CONTAINER_DATA_DIR}/$DUMP_NAME`);
    expect(restoreCode).toContain(`:${CONTAINER_DATA_DIR}`);
    expect(backupCode).toContain(`:${CONTAINER_DATA_DIR}`);
  });
});

describe("backup.sh and restore.sh agree on the artifact name", () => {
  const restoreDefault = readEnvExample("DATABASE_RESTORE_FILENAME");

  test("config.example.env ships DATABASE_RESTORE_FILENAME empty: the newest backup (#12903)", () => {
    // It used to ship db-31.backup, which is up to two months old after a short month.
    expect(restoreDefault).toBe("");
  });

  test("the dump backup.sh writes is the one restore.sh restores by default", () => {
    const backup = runScript(BACKUP_PATH, {
      env: { STUB_APP_VERSION: "18.3.0" },
    });
    const written = path.posix.basename(backup.nodeArguments[2]);
    const restore = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: {
        [`Backups/${written}`]: "PGDMP",
        [`Backups/${dumpName(daysAgo(3), "18.3.0")}`]: "PGDMP",
      },
      config: [
        "DATABASE_PASSWORD=notarealpassword",
        "DATABASE_RESTORE_DIRECTORY=./Backups",
        "DATABASE_RESTORE_FILENAME=",
        "",
      ],
    });

    expect(backup.status).toBe(0);
    expect(written).toMatch(DATED_DUMP_NAME);
    expect(restore.status).toBe(0);
    expect(restore.stdout).toContain(`Dump file       : `);
    expect(restore.stdout).toContain(`/Backups/${written}`);
    expect(restore.databaseArguments).toContain(
      `${CONTAINER_DATA_DIR}/${written}`,
    );
  });

  test(".gitignore keeps the produced artifact, and a run's unfinished one, out of git", () => {
    const ignored = read(path.join(REPO_ROOT, ".gitignore")).split("\n");
    expect(ignored).toContain("Backups/*.backup");
    expect(ignored).toContain("Backups/*.backup.partial");
  });

  test("the backup directory the artifact lands in is the one restore reads", () => {
    expect(readEnvExample("DATABASE_BACKUP_DIRECTORY")).toBe(
      readEnvExample("DATABASE_RESTORE_DIRECTORY"),
    );
  });
});

/**
 * Actually executes backup.sh or restore.sh in a throwaway directory, with
 * `docker`, `sudo` and `git` stubbed onto PATH. `docker run …` is the only
 * line that reaches a database, so a stub that records its arguments and
 * PGPASSWORD tells us whether the dump or the restore was really attempted —
 * no Docker, no Postgres and no root required. The `sudo` stub proves neither
 * script invokes sudo, and the `git` stub proves neither touches git.
 *
 * The scripts read config.env through Scripts/Install/WithConfig.sh, so the
 * copy has it too, where the repository keeps it. `config` replaces the
 * config.env lines below.
 *
 * backup.sh then tells the server how it went with `node
 * ./Scripts/Install/BackupScriptRun.js` (#7026): `node` is stubbed too, and
 * records its arguments; STUB_NODE_EXIT in `env` sets its exit code, and
 * `withoutNode` runs the script on a server without Node.js. STUB_DUMP in
 * `env` makes the dump fail ("fail"), fail once it has written part of it
 * ("fail-after-writing") or come out empty ("empty").
 * STUB_RESTORE="fail" makes pg_restore fail with exit code 2.
 * STUB_APP_VERSION is the version the running app answers with, and
 * STUB_DF_AVAILABLE_KB the room `df` says the folder has (#12903), on a disk
 * of STUB_DF_TOTAL_KB (100 GB unless set); STUB_PG_DATABASE_SIZE is the
 * database's size psql answers with (#12897).
 *
 * The script runs from the copy's folder, as `bash backup.sh`, unless `from`
 * names another folder to start it in ("/", or a folder of the copy's): then
 * it is run by its absolute path. `onlyPath` runs it as cron would, with no
 * environment but PATH - the stubs' folder, /usr/bin and /bin - and `wrap`
 * is a command to run it under (flock, to hold the copy's lock). `backupLog`
 * is what Backups/backup.log holds after it ran (#12897).
 *
 * The copy off the server (#12899): `docker run ... rclone/rclone:<tag>`
 * runs rclone's copyto, rcat, cat, lsf and deletefile against a folder of
 * the copy's that stands for the destination: `remote` fills it before the
 * run (a path under it, and the file's contents), and is what it holds
 * after the run (a path, and the file's bytes). STUB_RCLONE_FAIL names a
 * command that fails, saying the keys rclone was given, and
 * STUB_RCLONE_SHORT="true" makes copyto write two bytes of the file. A
 * ClickHouse folder (#13028) goes with copy, of a folder's files, and
 * purge, and lsf lists folders (--dirs-only) and a folder's files (-R):
 * STUB_RCLONE_SHORT_FOLDER="true" makes copy write two bytes of each.
 * `rcloneEnvironment` is the RCLONE_CONFIG_* environment rclone last ran
 * with. openssl, run in the postgres image, is the server's own. `runPath`
 * runs another of the copy's scripts, such as
 * Scripts/Install/BackupOffsite.sh, in place of the one copied.
 *
 * The scripts source Scripts/Install/BackupDumps.sh and others, so the copy
 * has each file they source or run (Utils/BackupScriptFiles.js reads which).
 * `files` writes files into the copy before it runs - a path under it, and
 * the file's contents, or { content, mtime } - `extraConfig` adds lines to
 * the config.env below, `backups` lists what the Backups folder holds
 * after it ran, `backupFiles` every file under it, by its path there, and
 * `backupContents` their bytes.
 *
 * restore.sh's steps (#12896) answer as a stack would unless told otherwise:
 * `docker compose ps` says STUB_RUNNING is running (app and ingress, with
 * the datastores), psql answers that the user may create databases and the
 * database is there, the user's to rename (STUB_PG_FACTS, "<may create>|<its
 * encoding>|<names taken>|<may rename it>|<its owner>"), and `npm start`
 * exits STUB_NPM_EXIT. STUB_LIST_EXIT fails
 * pg_restore --list, STUB_PG_CONNECT_EXIT the first connection,
 * STUB_PG_CREATE_EXIT the CREATE DATABASE, STUB_PG_RENAME_EXIT each rename,
 * STUB_MIGRATE_EXIT npm run migrate, STUB_STOP_EXIT docker compose stop and
 * STUB_VALKEY="fail" the cache clearing. `calls` lists every stubbed
 * command run, in order, as "<command> <arguments>", and `valkeyInput` is
 * what the Valkey container was given to run.
 *
 * @param {string} scriptPath
 * @param {{input?: string, env?: object, config?: Array<string>, args?: Array<string>, withoutNode?: boolean, skipDumpFixture?: boolean, createDumpAt?: string, files?: object, extraConfig?: Array<string>, from?: string, onlyPath?: boolean, wrap?: Array<string>, remote?: object, runPath?: string}} [options]
 */
/** Every file under `folder`, by its path there, with its bytes (#12899). */
function filesUnder(folder) {
  const files = {};
  const walk = (relative) => {
    for (const entry of fs.readdirSync(path.join(folder, relative), {
      withFileTypes: true,
    })) {
      const entryPath = relative ? `${relative}/${entry.name}` : entry.name;

      if (entry.isDirectory()) {
        walk(entryPath);
      } else {
        files[entryPath] = fs.readFileSync(path.join(folder, entryPath));
      }
    }
  };

  if (fs.existsSync(folder)) {
    walk("");
  }

  return files;
}

function runScript(scriptPath, options) {
  const settings = options || {};
  const script = path.basename(scriptPath);
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-script-"));

  try {
    fs.copyFileSync(scriptPath, path.join(directory, script));
    // What the scripts source and run beside them, as RestoreRuntime and ClickhouseBackupRuntime copy it.
    copyBackupScriptFiles(directory);

    for (const [relativePath, file] of Object.entries(settings.files || {})) {
      const target = path.join(directory, relativePath);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, typeof file === "string" ? file : file.content);
      if (typeof file !== "string" && file.mtime) {
        fs.utimesSync(target, file.mtime, file.mtime);
      }
    }
    fs.writeFileSync(
      path.join(directory, "config.env"),
      (
        settings.config || [
          "DATABASE_PASSWORD=notarealpassword",
          "DATABASE_BACKUP_USERNAME=postgres",
          "DATABASE_BACKUP_PASSWORD=",
          "DATABASE_BACKUP_HOST=localhost",
          "DATABASE_BACKUP_PORT=5432",
          "DATABASE_BACKUP_NAME=oneuptimedb",
          "DATABASE_BACKUP_DIRECTORY=./Backups",
          "DATABASE_RESTORE_USERNAME=postgres",
          "DATABASE_RESTORE_PASSWORD=",
          "DATABASE_RESTORE_HOST=localhost",
          "DATABASE_RESTORE_PORT=5432",
          "DATABASE_RESTORE_NAME=oneuptimedb",
          "DATABASE_RESTORE_DIRECTORY=./Backups",
          "DATABASE_RESTORE_FILENAME=db-31.backup",
          "",
        ]
      )
        .concat(settings.extraConfig || [])
        .join("\n"),
    );

    if (script === "restore.sh" && !settings.skipDumpFixture) {
      const dumpTarget =
        settings.createDumpAt ||
        path.join(directory, "Backups", "db-31.backup");
      fs.mkdirSync(path.dirname(dumpTarget), { recursive: true });
      fs.writeFileSync(dumpTarget, "PGDMP");
    }

    const binDirectory = path.join(directory, "bin");
    fs.mkdirSync(binDirectory);

    // Every stubbed command run, in order, a line each (#12896).
    const callsLog = path.join(directory, "calls.log");
    const valkeyInput = path.join(directory, "valkey.input");

    // Puts a `command` on PATH that appends its arguments to a log, runs
    // `then` (bash), and returns a reader for that log ("" when the command
    // never ran). The PGPASSWORD recorded is the last one given.
    const stub = (command, then) => {
      const log = path.join(directory, `${command}.log`);
      // Each argument on its own, NUL-ended, to tell one argument from two.
      const argumentsLog = path.join(directory, `${command}.arguments`);
      const pgPasswordLog = path.join(directory, `${command}.pgpassword`);
      fs.writeFileSync(
        path.join(binDirectory, command),
        `#!/bin/bash\nprintf '%s\\n' "$*" >> ${JSON.stringify(log)}\nprintf '%s %s\\n' ${JSON.stringify(command)} "$*" >> ${JSON.stringify(callsLog)}\nprintf '%s\\0' "$@" >> ${JSON.stringify(argumentsLog)}\nif [ -n "\${PGPASSWORD:-}" ]; then printf '%s' "$PGPASSWORD" > ${JSON.stringify(pgPasswordLog)}; fi\n${then || ""}\n`,
        { mode: 0o755 },
      );
      return {
        log: () => {
          return fs.existsSync(log) ? fs.readFileSync(log, "utf8") : "";
        },
        arguments: () => {
          return fs.existsSync(argumentsLog)
            ? fs.readFileSync(argumentsLog, "utf8").split("\0").slice(0, -1)
            : [];
        },
        pgPassword: () => {
          return fs.existsSync(pgPasswordLog)
            ? fs.readFileSync(pgPasswordLog, "utf8")
            : "";
        },
      };
    };

    // The destination of the copy off the server (#12899), and rclone against it.
    const remoteDirectory = path.join(directory, "remote");
    const rcloneEnvironmentLog = path.join(directory, "rclone.environment");
    fs.mkdirSync(remoteDirectory);
    for (const [relativePath, content] of Object.entries(
      settings.remote || {},
    )) {
      const target = path.join(remoteDirectory, relativePath);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content);
    }
    const rcloneStub = path.join(directory, "rclone-stub.sh");
    fs.writeFileSync(
      rcloneStub,
      [
        "# docker run [options] rclone/rclone:<tag> --config=/dev/null <command> [arguments]",
        `remote=${JSON.stringify(remoteDirectory)}`,
        'backups=""; offsite=""',
        'while [ "$#" -gt 0 ]; do',
        '  case "$1" in',
        '    --volume=*:/backups:ro) backups="${1#--volume=}"; backups="${backups%:/backups:ro}" ;;',
        '    --volume=*:/offsite) offsite="${1#--volume=}"; offsite="${offsite%:/offsite}" ;;',
        "    rclone/rclone:*) shift; break ;;",
        "  esac",
        "  shift",
        "done",
        'if [ "${1:-}" = "--config=/dev/null" ]; then shift; fi',
        'command="${1:-}"; shift',
        `env | grep '^RCLONE_CONFIG_OFFSITE_' | sort > ${JSON.stringify(rcloneEnvironmentLog)}`,
        "place() {",
        '  case "$1" in',
        '    offsite:*) printf \'%s/%s\\n\' "$remote" "${1#offsite:}" ;;',
        '    /offsite*) printf \'%s%s\\n\' "$offsite" "${1#/offsite}" ;;',
        '    /backups/*) printf \'%s/%s\\n\' "$backups" "${1#/backups/}" ;;',
        "  esac",
        "}",
        'if [ "${STUB_RCLONE_FAIL:-}" = "$command" ]; then',
        '  printf \'ERROR : %s failed: AccessDenied for %s and %s\\n\' "$command" "${RCLONE_CONFIG_OFFSITE_ACCESS_KEY_ID:-}" "${RCLONE_CONFIG_OFFSITE_SECRET_ACCESS_KEY:-}" >&2',
        "  exit 1",
        "fi",
        'case "$command" in',
        "  copyto)",
        '    mkdir -p "$(dirname "$(place "$2")")"',
        '    if [ "${STUB_RCLONE_SHORT:-}" = "true" ]; then head -c 2 "$(place "$1")" > "$(place "$2")"; else cp "$(place "$1")" "$(place "$2")"; fi',
        "    ;;",
        // A folder's files, into a folder there (#13028); STUB_RCLONE_SHORT_FOLDER="true" writes two bytes of each.
        "  copy)",
        '    mkdir -p "$(place "$2")"',
        '    for file in "$(place "$1")"/*; do',
        '      if [ ! -f "$file" ]; then continue; fi',
        '      if [ "${STUB_RCLONE_SHORT_FOLDER:-}" = "true" ]; then head -c 2 "$file" > "$(place "$2")/${file##*/}"; else cp "$file" "$(place "$2")/${file##*/}"; fi',
        "    done",
        "    ;;",
        '  purge) rm -rf "$(place "$1")" ;;',
        '  rcat) mkdir -p "$(dirname "$(place "$1")")"; cat > "$(place "$1")" ;;',
        '  cat) cat "$(place "$1")" ;;',
        '  deletefile) rm "$(place "$1")" ;;',
        "  lsf)",
        '    folder=""; format=""; dirs=""; recursive=""',
        '    for argument in "$@"; do case "$argument" in --format=*) format="${argument#--format=}" ;; --dirs-only) dirs="true" ;; -R) recursive="true" ;; --*) ;; *) folder="$argument" ;; esac; done',
        '    found="$(place "$folder")"',
        '    if [ -d "$found" ] && [ "$dirs" = "true" ]; then',
        '      for entry in "$found"/*; do',
        '        if [ -d "$entry" ]; then printf \'%s/\\n\' "${entry##*/}"; fi',
        "      done",
        '    elif [ -d "$found" ] && [ "$recursive" = "true" ]; then',
        "      (cd \"$found\" && find . -type f | sed 's|^\\./||' | sort) | while IFS= read -r file; do",
        '        if [ "$format" = "ps" ]; then printf \'%s;%s\\n\' "$file" "$(wc -c < "$found/$file" | tr -d \' \')"; else printf \'%s\\n\' "$file"; fi',
        "      done",
        '    elif [ -d "$found" ]; then',
        '      for file in "$found"/*; do',
        '        if [ ! -f "$file" ]; then continue; fi',
        '        if [ "$format" = "ps" ]; then printf \'%s;%s\\n\' "${file##*/}" "$(wc -c < "$file" | tr -d \' \')"; else printf \'%s\\n\' "${file##*/}"; fi',
        "      done",
        "    fi",
        "    ;;",
        '  *) echo "rclone stub: no $command" >&2; exit 2 ;;',
        "esac",
      ].join("\n"),
    );
    /*
     * clickhouse-client in the clickhouse container (#12901, #12909): each
     * statement it is given - by --query, else on its standard input - goes
     * to `clickhouseStatements`, and the CLICKHOUSE_PASSWORD it was given to
     * `clickhousePasswords`. It answers as OneUptime's ClickHouse would:
     * system.tables lists STUB_CH_TABLES ("<name>:<engine> ...", the
     * schema of a log table and its aggregate when unset) and
     * STUB_CH_VIEWS as materialized views; ClickHouse has the database
     * OneUptime uses unless STUB_CH_LIVE=0, and none of the names a restore
     * takes unless STUB_CH_TAKEN says how many; STUB_CH_BYTES is the size
     * of the tables. STUB_CH_EXPORT="fail" fails the list of tables (exit
     * 4), STUB_CH_DOWN="1" every statement on system.databases (exit 210),
     * and a statement that holds STUB_CH_FAIL_AT fails (exit 9).
     *
     * A native BACKUP or RESTORE DATABASE (#12902) is started in the
     * background, and system.backups says it was made, unless
     * STUB_CH_NATIVE is "fail" - ClickHouse refuses the statement (exit 3),
     * and clickhouse-client repeats it, as it does - or "async-fail": it
     * fails as it runs. Either says STUB_CH_BACKUP_ERROR. A File backup
     * takes STUB_CH_BYTES_ON_DISK of ClickHouse's disk, which has
     * STUB_CH_FREE free.
     */
    const clickhouseStatements = path.join(directory, "clickhouse.statements");
    const clickhousePasswords = path.join(directory, "clickhouse.passwords");
    const clickhouseStub = path.join(directory, "clickhouse-stub.sh");
    fs.writeFileSync(
      clickhouseStub,
      [
        "# docker compose exec [-T] [-e NAME]... clickhouse clickhouse-client [options]",
        'query=""; has_query=0',
        'for argument in "$@"; do case "$argument" in --query=*) query="${argument#--query=}"; has_query=1 ;; esac; done',
        'if [ "$has_query" -eq 0 ]; then query="$(cat)"; fi',
        `printf '%s\\0' "$query" >> ${JSON.stringify(clickhouseStatements)}`,
        `printf '%s\\0' "\${CLICKHOUSE_PASSWORD-(unset)}" >> ${JSON.stringify(clickhousePasswords)}`,
        'if [ -n "${STUB_CH_FAIL_AT:-}" ] && [[ "$query" == *"$STUB_CH_FAIL_AT"* ]]; then',
        '  if [ "$has_query" -eq 1 ] && [[ "$query" == "INSERT INTO "* ]]; then cat > /dev/null; fi',
        '  echo "Code: 9. DB::Exception: the stand-in refused: $STUB_CH_FAIL_AT" >&2',
        "  exit 9",
        "fi",
        'case "$query" in',
        '  "BACKUP DATABASE "* | "RESTORE DATABASE "*)',
        '    if [ "${STUB_CH_NATIVE:-ok}" = "fail" ]; then printf "%s\\n(query: %s)\\n" "${STUB_CH_BACKUP_ERROR:-Code: 36. DB::Exception: the stand-in refused it. (BAD_ARGUMENTS)}" "$query" >&2; exit 3; fi',
        '    if [[ "$query" == RESTORE* ]]; then printf "9e8f7a6b-1c2d-4e3f-8a4b-5c6d7e8f9a0b\\tRESTORING\\n"; else printf "8d7e6f5a-0b1c-4d2e-9f30-415263748596\\tCREATING_BACKUP\\n"; fi',
        "    ;;",
        '  *"FROM system.backups WHERE id = "*)',
        '    if [[ "$query" == *9e8f7a6b* ]]; then made=RESTORED; failed=RESTORE_FAILED; else made=BACKUP_CREATED; failed=BACKUP_FAILED; fi',
        '    if [ "${STUB_CH_NATIVE:-ok}" = "async-fail" ]; then printf "%s\\t%s, Stack trace (when copying this message, always include the lines below):\\n\\n0. DB::Exception::Exception\\n" "$failed" "${STUB_CH_BACKUP_ERROR:-Code: 499. DB::Exception: the stand-in failed it. (S3_ERROR)}"; else printf "%s\\t\\n" "$made"; fi',
        "    ;;",
        '  *"sum(bytes_on_disk)"*) printf \'%s\\n\' "${STUB_CH_BYTES_ON_DISK-1024}" ;;',
        '  *"FROM system.disks"*) printf \'%s\\n\' "${STUB_CH_FREE-1099511627776}" ;;',
        '  *"FROM system.tables WHERE database = \'"*"\' AND NOT is_temporary"*)',
        '    if [ "${STUB_CH_EXPORT:-ok}" = "fail" ]; then exit 4; fi',
        "    for entry in ${STUB_CH_TABLES-LogItemV3Local:ReplicatedMergeTree LogItemV3:Distributed LogCountBaselineLocal:ReplicatedAggregatingMergeTree LogCountBaseline:Distributed LogCountBaseline_mv:MaterializedView}; do",
        '      printf \'%s\\t%s\\n\' "${entry%%:*}" "${entry#*:}"',
        "    done",
        "    ;;",
        '  *"sum(data_uncompressed_bytes)"*) printf \'%s\\n\' "${STUB_CH_BYTES-1024}" ;;',
        '  "SHOW CREATE TABLE "*)',
        '    table="${query#*\\`.\\`}"; table="${table%%\\`*}"',
        "    printf 'CREATE TABLE oneuptime.%s\\n(\\n    `id` String\\n)\\nENGINE = ReplicatedMergeTree(\\x27/clickhouse/tables/{uuid}/{shard}\\x27, \\x27{replica}\\x27)\\nORDER BY id\\n' \"$table\"",
        "    ;;",
        '  "SELECT * FROM "*"FORMAT Native") printf "NATIVE_DATA" ;;',
        '  *"FROM system.databases"*)',
        '    if [ "${STUB_CH_DOWN:-}" = "1" ]; then exit 210; fi',
        '    if [[ "$query" == *"_restore_"* ]]; then printf \'%s\\n\' "${STUB_CH_TAKEN:-0}"; else printf \'%s\\n\' "${STUB_CH_LIVE:-1}"; fi',
        "    ;;",
        "  \"SELECT generateUUIDv4()\") printf '%s\\n' 0b5c4a5e-1c2d-4e3f-8a9b-0c1d2e3f4a5b ;;",
        '  "INSERT INTO "*) cat > /dev/null ;;',
        '  "SELECT create_table_query"*)',
        "    for view in ${STUB_CH_VIEWS-LogCountBaseline_mv}; do printf 'CREATE MATERIALIZED VIEW oneuptime.%s TO oneuptime.LogCountBaselineLocal AS SELECT 1;\\n' \"$view\"; done",
        "    ;;",
        '  "SELECT name FROM system.tables WHERE"*"MaterializedView"*) printf \'%s\\n\' ${STUB_CH_VIEWS-LogCountBaseline_mv} ;;',
        "esac",
        "exit 0",
      ].join("\n"),
    );

    // openssl, in the postgres image (#12899): the server's own, where it has one.
    const realOpenssl = spawnSync(
      "bash",
      ["--norc", "-c", "command -v openssl"],
      {
        encoding: "utf8",
      },
    ).stdout.trim();

    /*
     * The restore check's clock (#12907). The check times the scratch
     * PostgreSQL's pg_restore with two readings of `date -u +%s`, and off
     * the real clock a second that turned between them made a restore that
     * took no time take 1. With STUB_SCRATCH_RESTORE_SECONDS, `date -u +%s`
     * reads this file instead: the real time when first read, standing
     * still but for that pg_restore, which adds STUB_SCRATCH_RESTORE_SECONDS
     * to it. Any other date is the real one's.
     */
    const clock = path.join(directory, "clock");
    const realDate = spawnSync("bash", ["--norc", "-c", "command -v date"], {
      encoding: "utf8",
    }).stdout.trim();
    // The real time, unless the clock was read already.
    const startClock = `if [ ! -s ${JSON.stringify(clock)} ]; then ${JSON.stringify(realDate)} -u +%s > ${JSON.stringify(clock)}; fi`;

    /*
     * `docker run ... pg_dump --file=...` writes the dump into the
     * mounted folder, as the container would, unless STUB_DUMP says it
     * fails ("fail") or writes nothing ("empty").
     * `docker run ... pg_restore ...` exits 2 when STUB_RESTORE="fail";
     * `pg_restore --list` exits STUB_LIST_EXIT.
     * `docker run ... psql --command=...` answers restore.sh's statements
     * (#12896): see runScript's comment.
     * `docker compose exec ... clickhouse-client ...` is the ClickHouse
     * stand-in's, above.
     * The restore check's scratch PostgreSQL (#12907): `docker run --detach`
     * exits STUB_SCRATCH_RUN_EXIT, `docker exec <name> pg_isready` exits
     * STUB_SCRATCH_READY_EXIT, `docker exec <name> df` says
     * STUB_SCRATCH_AVAILABLE_KB of STUB_SCRATCH_TOTAL_KB are free (100 GB of
     * 100 GB), `docker exec <name> pg_restore` takes
     * STUB_SCRATCH_RESTORE_SECONDS on the restore check's clock (above), and
     * the projects it counts are STUB_PG_PROJECTS (3).
     */
    const dockerLog = stub(
      "docker",
      [
        `for argument in "$@"; do case "$argument" in rclone/rclone:*) exec bash ${JSON.stringify(rcloneStub)} "$@" ;; clickhouse-client) exec bash ${JSON.stringify(clickhouseStub)} "$@" ;; esac; done`,
        'is_openssl=0; for argument in "$@"; do if [ "$argument" = "openssl" ]; then is_openssl=1; fi; done',
        'if [ "$is_openssl" -eq 1 ]; then',
        '  while [ "$1" != "openssl" ]; do shift; done',
        "  shift",
        realOpenssl
          ? `  exec ${JSON.stringify(realOpenssl)} "$@"`
          : "  printf 'Salted__'; exec cat",
        "fi",
        'if [ "$1" = "run" ] && [ "${2:-}" = "--detach" ]; then exit "${STUB_SCRATCH_RUN_EXIT:-0}"; fi',
        'if [ "$1" = "exec" ]; then',
        '  case "${3:-}" in',
        '    pg_isready) exit "${STUB_SCRATCH_READY_EXIT:-0}" ;;',
        "    df) printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n'; printf '/dev/stub %s 0 %s 1%% /var/lib/postgresql/data\\n' \"${STUB_SCRATCH_TOTAL_KB:-104857600}\" \"${STUB_SCRATCH_AVAILABLE_KB:-104857600}\"; exit 0 ;;",
        // Then on to pg_restore's outcome, below.
        `    pg_restore) if [ -n "\${STUB_SCRATCH_RESTORE_SECONDS:-}" ]; then ${startClock}; read -r now < ${JSON.stringify(clock)}; printf '%s\\n' "$((now + STUB_SCRATCH_RESTORE_SECONDS))" > ${JSON.stringify(clock)}; fi ;;`,
        "  esac",
        "fi",
        'if [ "$1" = "inspect" ]; then',
        '  if [ -z "${STUB_APP_VERSION:-}" ]; then exit 1; fi',
        '  case "$*" in',
        '    *"Config.Env"*) printf "APP_VERSION=%s\\n" "$STUB_APP_VERSION" ;;',
        '    *"Config.Labels"*) printf "%s\\n" "$STUB_APP_VERSION" ;;',
        "  esac",
        "  exit 0",
        "fi",
        'if [ "$1" = "compose" ]; then',
        '  case "$*" in',
        '    "compose ps --all --quiet app") if [ -z "${STUB_APP_VERSION:-}" ]; then exit 0; fi; printf "abcdef012345\\n" ;;',
        '    "compose ps "*) printf "%s\\n" ${STUB_RUNNING-app ingress postgres valkey clickhouse} ;;',
        '    "compose stop "*) exit "${STUB_STOP_EXIT:-0}" ;;',
        '    "compose run "*" app migrate") exit "${STUB_MIGRATE_EXIT:-0}" ;;',
        `    "compose exec "*" valkey sh -s") cat > ${JSON.stringify(valkeyInput)}; if [ "\${STUB_VALKEY:-ok}" = "fail" ]; then exit 1; fi; printf "3\\n" ;;`,
        '    "compose exec -T clickhouse test -f "*)',
        '      case "${STUB_CH_FILE_BACKUP:-there}" in',
        "        missing) exit 1 ;;",
        // One archive file: nothing is inside it, and only its own path is a file.
        '        archive) case "$*" in *" -o -f "*.zip) ;; *) exit 1 ;; esac ;;',
        "      esac ;;",
        "  esac",
        "  exit 0",
        "fi",
        'volume=""; file=""; is_restore=0; is_list=0; is_psql=0; to=""; statements=()',
        'for argument in "$@"; do',
        '  case "$argument" in',
        '    --volume=*) volume="${argument#--volume=}"; volume="${volume%%:/var/lib/postgresql/data}" ;;',
        "    --file=-) to=stdout ;;",
        '    --file=*) file="${argument#--file=}" ;;',
        "    --dbname=*) to=database ;;",
        "    */pg_restore|pg_restore) is_restore=1 ;;",
        "    --list) is_list=1 ;;",
        "    */psql|psql) is_psql=1 ;;",
        '    --command=*) statements+=("${argument#--command=}") ;;',
        "  esac",
        "done",
        'if [ "$is_psql" -eq 1 ]; then',
        '  for statement in "${statements[@]}"; do',
        '    case "$statement" in',
        '      "SELECT 1") exit "${STUB_PG_CONNECT_EXIT:-0}" ;;',
        '      *rolcreatedb*) printf "%s\\n" "${STUB_PG_FACTS-true|UTF8|0|true|postgres}" ;;',
        '      "CREATE DATABASE "*) if [ -n "${STUB_PG_CREATE_EXIT:-}" ]; then exit "$STUB_PG_CREATE_EXIT"; fi ;;',
        '      *" RENAME TO "*) if [ -n "${STUB_PG_RENAME_EXIT:-}" ]; then exit "$STUB_PG_RENAME_EXIT"; fi ;;',
        '      "SELECT NOT EXISTS "*) printf "false\\n" ;;',
        '      *pg_database_size*) printf "%s\\n" "${STUB_PG_DATABASE_SIZE:-}" ;;',
        '      *\'count(*) FROM "Project"\'*) printf "%s\\n" "${STUB_PG_PROJECTS-3}" ;;',
        "    esac",
        "  done",
        "  exit 0",
        "fi",
        'if [ "$is_list" -eq 1 ]; then',
        '  exit "${STUB_LIST_EXIT:-0}"',
        "fi",
        // As PostgreSQL's own does since 12.
        'if [ "$is_restore" -eq 1 ] && [ -z "$to" ]; then',
        '  echo "pg_restore: error: one of -d/--dbname and -f/--file must be specified" >&2; exit 1',
        "fi",
        'if [ "$is_restore" -eq 1 ] && [ "$to" = "stdout" ]; then',
        '  printf "%s" "${STUB_DUMP_DATA:-}"; exit 0',
        "fi",
        'if [ "$is_restore" -eq 1 ] && [ "${STUB_RESTORE:-ok}" = "fail" ]; then',
        "  exit 2",
        "fi",
        'if [ -n "$file" ] && [ -n "$volume" ]; then',
        '  case "${STUB_DUMP:-write}" in',
        "    fail) exit 1 ;;",
        "    fail-after-writing) printf 'PGD' > \"$volume/${file##*/}\"; exit 1 ;;",
        '    empty) : > "$volume/${file##*/}" ;;',
        "    *) printf 'PGDMP' > \"$volume/${file##*/}\" ;;",
        "  esac",
        "fi",
      ].join("\n"),
    );
    const sudoLog = stub("sudo", "exit 99");
    const gitLog = stub("git");
    /*
     * The report to the server (#7026), and the key check, which exits
     * STUB_NODE_EXIT, or reads STUB_DUMP_DATA for real when that is set.
     */
    const nodeLog = stub(
      "node",
      [
        `if [ -n "\${STUB_DUMP_DATA:-}" ] && [ "$1" = "./Scripts/Install/EncryptionKeyCheck.js" ]; then shift; exec ${JSON.stringify(process.execPath)} ${JSON.stringify(path.join(REPO_ROOT, "Scripts", "Install", "EncryptionKeyCheck.js"))} "$@"; fi`,
        'exit "${STUB_NODE_EXIT:-0}"',
      ].join("\n"),
    );
    // npm start, which restore.sh starts OneUptime again with (#12896).
    const npmLog = stub("npm", 'exit "${STUB_NPM_EXIT:-0}"');
    // The room the backup folder has (#12903): STUB_DF_AVAILABLE_KB, else the real df's answer.
    const realDf = spawnSync("bash", ["--norc", "-c", "command -v df"], {
      encoding: "utf8",
    }).stdout.trim();
    stub(
      "df",
      [
        'if [ -n "${STUB_DF_AVAILABLE_KB:-}" ]; then',
        "  printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n'",
        '  printf \'/dev/stub %s 0 %s 1%% /\\n\' "${STUB_DF_TOTAL_KB:-104857600}" "$STUB_DF_AVAILABLE_KB"',
        "  exit 0",
        "fi",
        `exec ${JSON.stringify(realDf)} "$@"`,
      ].join("\n"),
    );
    // date, on the restore check's clock (above): only for a run that sets STUB_SCRATCH_RESTORE_SECONDS.
    if ((settings.env || {}).STUB_SCRATCH_RESTORE_SECONDS !== undefined) {
      fs.writeFileSync(
        path.join(binDirectory, "date"),
        [
          "#!/bin/bash",
          'case "$*" in',
          '  "-u +%s" | "+%s")',
          `    ${startClock}`,
          `    read -r now < ${JSON.stringify(clock)}`,
          "    printf '%s\\n' \"$now\"",
          "    exit 0",
          "    ;;",
          "esac",
          `exec ${JSON.stringify(realDate)} "$@"`,
        ].join("\n"),
        { mode: 0o755 },
      );
    }

    /*
     * A server without Node.js: PATH holds the stubs but node and npm, and
     * what the scripts and WithConfig.sh run besides their shells' own
     * commands.
     */
    let pathValue = `${binDirectory}:${process.env.PATH}`;

    if (settings.withoutNode) {
      fs.rmSync(path.join(binDirectory, "node"));
      fs.rmSync(path.join(binDirectory, "npm"));

      for (const command of [
        "bash",
        "sh",
        "mkdir",
        "date",
        // Their cd "$(dirname "$0")", into their own folder (#12897).
        "dirname",
        // Scripts/Install/BackupDumps.sh's (#12903).
        "awk",
        "sort",
        "wc",
        "tr",
        "sed",
        "mv",
        "rm",
        // The docker stub's, which keeps what restore.sh hands Valkey (#12896).
        "cat",
      ]) {
        const found = spawnSync(
          "bash",
          ["--norc", "-c", `command -v ${command}`],
          {
            encoding: "utf8",
          },
        ).stdout.trim();
        fs.symlinkSync(found, path.join(binDirectory, command));
      }

      pathValue = binDirectory;
    }

    // Where it starts (#12897): its own folder, or another, by its absolute path.
    const startIn = settings.from
      ? path.resolve(directory, settings.from)
      : directory;
    fs.mkdirSync(startIn, { recursive: true });
    const command = (settings.wrap || []).concat([
      "bash",
      settings.runPath ||
        (settings.from ? path.join(directory, script) : script),
      ...(settings.args || []),
    ]);

    const result = spawnSync(command[0], command.slice(1), {
      cwd: startIn,
      encoding: "utf8",
      input: settings.input === undefined ? "" : settings.input,
      env: settings.onlyPath
        ? Object.assign(
            { PATH: `${binDirectory}:/usr/bin:/bin` },
            settings.env || {},
          )
        : Object.assign(
            {},
            inheritedEnvironment(),
            { PATH: pathValue },
            settings.env || {},
          ),
    });

    /*
     * A server without Node.js lacks nothing else they run. A command left
     * out above is "command not found", which bash 5.2 went on past: with
     * no dirname, cd "$(dirname "$0")" was cd "", which changed nothing.
     * bash 5.3, the ubuntu-26.04 runner's, refuses cd "" and ended the run.
     */
    if (settings.withoutNode) {
      expect(result.stderr).not.toContain("command not found");
    }

    const backupsFolder = path.join(directory, "Backups");
    const backupLog = path.join(backupsFolder, "backup.log");
    const backupContents = filesUnder(backupsFolder);

    return {
      status: result.status,
      stdout: result.stdout || "",
      stderr: result.stderr || "",
      directory: directory,
      configAfter: fs.readFileSync(path.join(directory, "config.env"), "utf8"),
      databaseCommand: dockerLog.log(),
      databaseArguments: dockerLog.arguments(),
      pgPassword: dockerLog.pgPassword(),
      sudoCommand: sudoLog.log(),
      gitCommand: gitLog.log(),
      nodeArguments: nodeLog.arguments(),
      npmCommand: npmLog.log(),
      calls: fs.existsSync(callsLog)
        ? fs.readFileSync(callsLog, "utf8").split("\n").slice(0, -1)
        : [],
      valkeyInput: fs.existsSync(valkeyInput)
        ? fs.readFileSync(valkeyInput, "utf8")
        : undefined,
      backups: fs.existsSync(backupsFolder)
        ? fs.readdirSync(backupsFolder).sort()
        : [],
      backupFiles: Object.keys(backupContents).sort(),
      backupContents: backupContents,
      clickhouseStatements: fs.existsSync(clickhouseStatements)
        ? fs.readFileSync(clickhouseStatements, "utf8").split("\0").slice(0, -1)
        : [],
      clickhousePasswords: fs.existsSync(clickhousePasswords)
        ? fs.readFileSync(clickhousePasswords, "utf8").split("\0").slice(0, -1)
        : [],
      backupLog:
        fs.existsSync(backupLog) && fs.statSync(backupLog).isFile()
          ? fs.readFileSync(backupLog, "utf8")
          : undefined,
      remote: filesUnder(remoteDirectory),
      rcloneEnvironment: fs.existsSync(rcloneEnvironmentLog)
        ? fs.readFileSync(rcloneEnvironmentLog, "utf8")
        : "",
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

/*
 * restore.sh used to run pg_restore --clean --if-exists into the live
 * database, behind a question. It now restores into a new database and
 * switches OneUptime to it once that worked (#12896); the question stays,
 * and a no - or no answer at all - still changes nothing.
 */

/** What a run of restore.sh changed, as against what it only read. */
function changesMade(run) {
  return run.calls.filter((call) => {
    return (
      RESTORE_INTO.test(call) ||
      /CREATE DATABASE|DROP DATABASE| RENAME TO |RENAME DATABASE|DROP TABLE|INSERT INTO|ALLOW_CONNECTIONS|\/usr\/bin\/pg_dump |^docker compose (stop|start|run|up) | valkey sh -s$|^npm /.test(
        call,
      )
    );
  });
}

describe("restore.sh asks before it changes anything", () => {
  test("it says what it replaces, and how, before it asks", () => {
    const run = runScript(RESTORE_PATH, { input: "n\n" });

    expect(run.stdout).toContain(
      "WARNING: this restore replaces the database oneuptimedb with the backup.",
    );
    expect(run.stdout).toMatch(
      /- The backup is restored into a new database, oneuptimedb_restore_\d{14}\./,
    );
    expect(run.stdout).toMatch(
      /- Only then does it take the place of oneuptimedb, which is kept as oneuptimedb_old_\d{14}\./,
    );
    expect(run.stdout).toContain(
      "If a step fails, oneuptimedb stays as it is.",
    );
  });

  test("declining changes nothing, with a non-zero status", () => {
    const run = runScript(RESTORE_PATH, { input: "n\n" });

    expect(run.status).not.toBe(0);
    expect(run.stdout).toContain("Restore aborted. Nothing was changed.");
    expect(changesMade(run)).toEqual([]);
  });

  test("a non-interactive run (EOF on stdin) aborts instead of restoring", () => {
    // The dangerous failure mode for a cron or CI caller: a prompt that reads
    // EOF as "yes" would replace the database unattended, and one that
    // aborted with status 0 would make a no-op restore look like a success.
    const run = runScript(RESTORE_PATH, { input: "" });

    expect(run.status).not.toBe(0);
    expect(changesMade(run)).toEqual([]);
  });

  test("confirming restores the configured dump", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });
    const restore = run.calls.find((call) => {
      return RESTORE_INTO.test(call);
    });

    expect(run.status).toBe(0);
    expect(restore).toContain(`${CONTAINER_DATA_DIR}/db-31.backup`);
    expect(run.stdout).toContain(
      "Restore Completed: oneuptimedb holds the backup db-31.backup.",
    );
  });

  test("DATABASE_RESTORE_ASSUME_YES=1 skips the prompt for unattended restores", () => {
    const run = runScript(RESTORE_PATH, {
      input: "",
      env: { DATABASE_RESTORE_ASSUME_YES: "1" },
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "DATABASE_RESTORE_ASSUME_YES=1 is set, skipping confirmation.",
    );
    expect(run.databaseCommand).toMatch(RESTORE_INTO);
  });
});

/**
 * #17692: OneUptime's queue is in PostgreSQL, so a dump of all of it held what
 * waited at that moment, and a restore ran it a second time, days later: an
 * email sent again, a monitor judged on a request of that night. A backup made
 * while OneUptime runs leaves those rows out, as the Enterprise Edition's does.
 */
describe("what waits in the queue is not restored with a backup (#17692)", () => {
  const leftOutOf = (run) => {
    return (
      run.databaseCommand.match(/--exclude-table-data=public\.\w+/g) || []
    ).map((argument) => {
      return argument.replace("--exclude-table-data=public.", "");
    });
  };

  test("while OneUptime runs, npm run backup leaves the queue's rows out", () => {
    const run = runScript(BACKUP_PATH);

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(
      /pg_dump --format=custom --exclude-table-data=public\.ou_jobs /,
    );
    expect(leftOutOf(run)).toEqual(
      expect.arrayContaining(["ou_jobs", "ou_incoming_requests"]),
    );
  });

  test.each([
    ["oneuptime backup", "rust/crates/ou-ops/src/postgres.rs"],
    ["the Enterprise Edition's backups", "ee/Rust/ou-ee/src/postgres_tools.rs"],
  ])("%s leave out the same tables", (_name, file) => {
    const source = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
    const list =
      /const \w+: \[&str; \d+\] = \[((?:\s*"[^"]*ou_\w+",)+)\s*\];/.exec(
        source,
      );

    expect(list).not.toBeNull();
    expect(list[1].match(/ou_\w+/g)).toEqual(leftOutOf(runScript(BACKUP_PATH)));
  });

  test("with OneUptime stopped, as for a move to another server, what waits goes along", () => {
    const run = runScript(BACKUP_PATH, {
      env: { STUB_RUNNING: "postgres valkey clickhouse" },
    });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(/pg_dump --format=custom --dbname=/);
    expect(leftOutOf(run)).toEqual([]);
  });

  test("the copy a restore makes of the database it replaces keeps what waits", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(/pg_dump --format=custom --dbname=/);
    expect(leftOutOf(run)).toEqual([]);
  });
});

/**
 * Both scripts used to start with `git pull`, so every backup — once a day, as
 * the guide asks — moved the checkout to the branch's latest commit without
 * `npm run update`, and the next backup ran whatever backup.sh it had pulled.
 * Updating OneUptime is a step of its own: neither script touches the
 * checkout it runs from.
 */
describe("backup.sh and restore.sh leave the checkout alone", () => {
  test("backup.sh dumps the database without running git", () => {
    const run = runScript(BACKUP_PATH);
    expect(run.databaseCommand).toMatch(/pg_dump\b[^\n]*--format=custom\b/);
    expect(run.gitCommand).toBe("");
    expect(run.status).toBe(0);
  });

  test("restore.sh restores the database without running git", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });
    expect(run.databaseCommand).toMatch(/pg_restore\b/);
    expect(run.gitCommand).toBe("");
    expect(run.status).toBe(0);
  });

  test.each([
    ["backup.sh", backupCode],
    ["restore.sh", restoreCode],
  ])("%s runs git on no path, taken or not", (_name, code) => {
    expect(code).not.toMatch(/\bgit\b/);
  });
});

/*
 * Both scripts read config.env the way npm start does (WithConfig.sh). They
 * used to `export $(grep -v '^#' config.env | xargs)`, which split a value at
 * its spaces and expanded a * into the folder's file names.
 */
describe("backup.sh and restore.sh read config.env's values as written", () => {
  const BACKUP_SETTINGS = [
    "DATABASE_BACKUP_USERNAME=postgres",
    'DATABASE_BACKUP_PASSWORD="two words*"',
    "DATABASE_BACKUP_HOST=localhost",
    "DATABASE_BACKUP_NAME=oneuptimedb",
    "DATABASE_BACKUP_DIRECTORY=/Backups",
  ];

  test("a password with a space and a * reaches pg_dump via PGPASSWORD env without appearing in argv", () => {
    const run = runScript(BACKUP_PATH, {
      config: [...BACKUP_SETTINGS, "DATABASE_BACKUP_PORT=5432", ""],
    });

    expect(run.status).toBe(0);
    expect(run.pgPassword).toBe("two words*");
    expect(run.databaseArguments).toContain("-e");
    expect(run.databaseArguments).toContain("PGPASSWORD");
    expect(run.databaseArguments).toContain(
      "--dbname=postgresql://postgres@localhost:5432/oneuptimedb",
    );
    expect(run.databaseCommand).not.toContain("two words*");
  });

  test("a backup folder with a space in it is one volume argument", () => {
    const run = runScript(BACKUP_PATH, {
      config: [
        "DATABASE_BACKUP_USERNAME=postgres",
        "DATABASE_BACKUP_PASSWORD=notarealpassword",
        "DATABASE_BACKUP_HOST=localhost",
        "DATABASE_BACKUP_NAME=oneuptimedb",
        "DATABASE_BACKUP_DIRECTORY=./My Backups",
        "",
      ],
    });
    const volume = run.databaseArguments.find((argument) => {
      return argument.startsWith("--volume=");
    });

    expect(run.status).toBe(0);
    expect(volume).toMatch(/\/My Backups:\/var\/lib\/postgresql\/data$/);
  });

  test("an empty DATABASE_BACKUP_PORT is the port PostgreSQL is published on, 5400 unless DATABASE_PUBLISHED_PORT moves it", () => {
    const shipped = runScript(BACKUP_PATH, {
      config: [...BACKUP_SETTINGS, "DATABASE_BACKUP_PORT=", ""],
    });
    const moved = runScript(BACKUP_PATH, {
      config: [
        ...BACKUP_SETTINGS,
        "DATABASE_PUBLISHED_PORT=5401",
        "DATABASE_BACKUP_PORT=",
        "",
      ],
    });
    const own = runScript(BACKUP_PATH, {
      config: [
        ...BACKUP_SETTINGS,
        "DATABASE_PUBLISHED_PORT=5401",
        "DATABASE_BACKUP_PORT=6543",
        "",
      ],
    });

    expect(shipped.databaseCommand).toContain("@localhost:5400/oneuptimedb");
    expect(moved.databaseCommand).toContain("@localhost:5401/oneuptimedb");
    expect(own.databaseCommand).toContain("@localhost:6543/oneuptimedb");
  });

  test("restore.sh's port follows DATABASE_PUBLISHED_PORT the same way, and says so before it asks", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      config: [
        "DATABASE_RESTORE_USERNAME=postgres",
        "DATABASE_RESTORE_PASSWORD=notarealpassword",
        "DATABASE_RESTORE_HOST=host.docker.internal",
        "DATABASE_PUBLISHED_PORT=5401",
        "DATABASE_RESTORE_PORT=",
        "DATABASE_RESTORE_NAME=oneuptimedb",
        "DATABASE_RESTORE_DIRECTORY=/Backups",
        "DATABASE_RESTORE_FILENAME=db-31.backup",
        "",
      ],
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "Target database : oneuptimedb on host.docker.internal:5401",
    );
    expect(run.databaseCommand).toContain(
      "@host.docker.internal:5401/oneuptimedb",
    );
  });

  test.each([
    ["backup.sh", backupCode],
    ["restore.sh", restoreCode],
  ])("%s no longer exports config.env with xargs", (_name, code) => {
    expect(code).not.toContain("xargs");
    expect(code).toContain(
      // From its own folder, wherever it was started (#12897).
      'exec sh ./Scripts/Install/WithConfig.sh bash "./${0##*/}" "$@"',
    );
  });
});

describe("shell syntax", () => {
  test.each([
    ["backup.sh", BACKUP_PATH],
    ["restore.sh", RESTORE_PATH],
    ["Scripts/Install/BackupDumps.sh", DUMPS_LIBRARY_PATH],
    ["Scripts/Install/BackupOffsite.sh", OFFSITE_LIBRARY_PATH],
    ["Scripts/Install/BackupClickhouse.sh", CLICKHOUSE_LIBRARY_PATH],
    ["Scripts/Install/BackupVerify.sh", VERIFY_LIBRARY_PATH],
  ])("%s parses under bash -n", (_name, filePath) => {
    const result = spawnSync("bash", ["-n", filePath], { encoding: "utf8" });
    expect(result.stderr.trim()).toBe("");
    expect(result.status).toBe(0);
  });

  // It runs in the Valkey image, under BusyBox's sh (#12896).
  test("Scripts/Install/ClearPermissionCaches.sh parses under sh -n", () => {
    const result = spawnSync("sh", ["-n", CLEAR_CACHES_PATH], {
      encoding: "utf8",
    });
    expect(result.stderr.trim()).toBe("");
    expect(result.status).toBe(0);
  });

  const hasShellcheck = (() => {
    try {
      execFileSync("shellcheck", ["--version"], { stdio: "ignore" });
      return true;
    } catch (error) {
      return false;
    }
  })();

  // shellcheck is not installed everywhere; skip rather than fail when absent.
  const maybe = hasShellcheck ? test.each : test.skip.each;

  maybe([
    ["backup.sh", BACKUP_PATH, "bash"],
    ["restore.sh", RESTORE_PATH, "bash"],
    ["Scripts/Install/BackupDumps.sh", DUMPS_LIBRARY_PATH, "bash"],
    ["Scripts/Install/BackupOffsite.sh", OFFSITE_LIBRARY_PATH, "bash"],
    ["Scripts/Install/BackupClickhouse.sh", CLICKHOUSE_LIBRARY_PATH, "bash"],
    ["Scripts/Install/BackupVerify.sh", VERIFY_LIBRARY_PATH, "bash"],
    ["Scripts/Install/ClearPermissionCaches.sh", CLEAR_CACHES_PATH, "sh"],
  ])("%s has no shellcheck errors", (_name, filePath, shell) => {
    // Severity "error" only: these scripts predate shellcheck and are full of
    // pre-existing style/info warnings (SC2046 word splitting on $(pwd), etc.)
    // that are out of scope here.
    const result = spawnSync(
      "shellcheck",
      ["--severity=error", `--shell=${shell}`, filePath],
      { encoding: "utf8" },
    );
    expect(`${result.stdout}${result.stderr}`.trim()).toBe("");
    expect(result.status).toBe(0);
  });
});

/*
 * #7026: once pg_dump is done, backup.sh tells OneUptime how it went, so
 * Server Setup measures the server's backups. A backup is a dump pg_dump
 * finished that is not empty: the script used to say "Backup completed
 * successfully!" and exit 0 whatever pg_dump did. Telling the server never
 * changes how the backup went, whatever the server answers, and a server
 * without Node.js is told why it was not told.
 */
describe("backup.sh tells OneUptime how it went", () => {
  const DUMP_NAME =
    /\/Backups\/db-\d{4}-\d{2}-\d{2}T\d{4}Z-v[0-9A-Za-z][0-9A-Za-z._+-]*\.backup$/;

  test("a dump pg_dump finished: said, reported as 0 with the dump, and the script ends well", () => {
    const run = runScript(BACKUP_PATH);

    expect(run.status).toBe(0);
    expect(run.stdout).toContain("Backup completed successfully:");
    expect(run.nodeArguments.slice(0, 2)).toEqual([
      "./Scripts/Install/BackupScriptRun.js",
      "0",
    ]);
    expect(run.nodeArguments[2]).toMatch(DUMP_NAME);
    // ClickHouse was not asked for (#12910).
    expect(run.nodeArguments[3]).toBe("--clickhouse=skipped");
    // Nor a copy off the server (#12899).
    expect(run.nodeArguments[4]).toBe("--offsite=skipped");
    expect(run.nodeArguments).toHaveLength(5);
  });

  test("pg_dump failed: said, reported with its exit status, and the script ends with an error", () => {
    const run = runScript(BACKUP_PATH, { env: { STUB_DUMP: "fail" } });

    expect(run.status).toBe(1);
    expect(run.stdout).not.toContain("Backup completed successfully");
    expect(run.stdout).toContain("Backup failed: pg_dump exited with 1.");
    expect(run.nodeArguments[1]).toBe("1");
  });

  test("pg_dump exited 0 but wrote an empty dump: no backup, and the script ends with an error", () => {
    const run = runScript(BACKUP_PATH, { env: { STUB_DUMP: "empty" } });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain("Backup failed: pg_dump exited with 0.");
    // The tool measures the dump itself: an empty one is no backup there either.
    expect(run.nodeArguments[1]).toBe("0");
  });

  test("whatever the report answers, the backup's own exit status stands", () => {
    const told = runScript(BACKUP_PATH, { env: { STUB_NODE_EXIT: "1" } });
    const failedAndUntold = runScript(BACKUP_PATH, {
      env: { STUB_DUMP: "fail", STUB_NODE_EXIT: "1" },
    });

    expect(told.status).toBe(0);
    expect(failedAndUntold.status).toBe(1);
  });

  test("on a server without Node.js the backup still runs, and says the server was not told", () => {
    const run = runScript(BACKUP_PATH, { withoutNode: true });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(/pg_dump\b/);
    expect(run.stdout).toContain(
      "OneUptime was not told about this backup: Node.js is not installed on this server.",
    );
  });

  test("the dump reported is the one written, under the name worked out before pg_dump ran", () => {
    const run = runScript(BACKUP_PATH);
    const file = run.databaseArguments.find((argument) => {
      return argument.startsWith("--file=");
    });
    const written = path.posix.basename(file).replace(/\.partial$/, "");

    // pg_dump writes <name>.partial, which becomes <name> once it is a dump.
    expect(file).toBe(`--file=/var/lib/postgresql/data/${written}.partial`);
    expect(written).toMatch(DATED_DUMP_NAME);
    expect(path.posix.basename(run.nodeArguments[2])).toBe(written);
    expect(run.backups).toEqual([written]);
  });

  test("the report reads nothing of the key or the database password from the command line", () => {
    expect(backupCode).toContain(
      'node ./Scripts/Install/BackupScriptRun.js "$BACKUP_STATUS" "$BACKUP_FOLDER/$BACKUP_FILE_NAME" "${BACKUP_REPORT_OPTIONS[@]}" || true',
    );
    expect(backupCode).toContain(
      'BACKUP_REPORT_OPTIONS=(--clickhouse="$CLICKHOUSE_OUTCOME" --offsite="$OFFSITE_OUTCOME")',
    );
    expect(backupCode).toContain("BACKUP_REPORT_OPTIONS+=(--refused=no-room)");

    const reportLine = backupCode.split("\n").find((line) => {
      return line.includes("BackupScriptRun.js");
    });

    expect(reportLine).not.toMatch(/SECRET|PASSWORD|clusterkey/i);
  });
});

describe("backup.sh and restore.sh P0 self-hosting fixes (#11687)", () => {
  // #12893: the major version docker-compose.base.yml runs, 15 on an install made before POSTGRES_VERSION.
  test("pins the PostgreSQL docker-compose.base.yml runs and never invokes sudo", () => {
    // From the registry IMAGE_REGISTRY names, when config.env names one (#12978).
    const image =
      'POSTGRES_IMAGE="${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}"';

    expect(backupCode).toContain(image);
    expect(backupCode).not.toContain("postgres:latest");
    expect(backupCode).not.toMatch(/\bsudo\b/);

    expect(restoreCode).toContain(image);
    expect(restoreCode).not.toContain("postgres:latest");
    expect(restoreCode).not.toMatch(/\bsudo\b/);

    const backupRun = runScript(BACKUP_PATH);
    expect(backupRun.status).toBe(0);
    expect(backupRun.sudoCommand).toBe("");

    const restoreRun = runScript(RESTORE_PATH, { input: "y\n" });
    expect(restoreRun.status).toBe(0);
    expect(restoreRun.sudoCommand).toBe("");
  });

  test("stock config.example.env resolves DATABASE_BACKUP_PASSWORD and DATABASE_RESTORE_PASSWORD to DATABASE_PASSWORD", () => {
    const stockLines = read(CONFIG_EXAMPLE_PATH)
      .split("\n")
      .map((line) => {
        return line.startsWith("DATABASE_PASSWORD=")
          ? "DATABASE_PASSWORD=stock-generated-secret"
          : line;
      });

    const backupRun = runScript(BACKUP_PATH, { config: stockLines });
    expect(backupRun.status).toBe(0);
    expect(backupRun.pgPassword).toBe("stock-generated-secret");

    const restoreRun = runScript(RESTORE_PATH, {
      input: "y\n",
      config: stockLines,
    });
    expect(restoreRun.status).toBe(0);
    expect(restoreRun.pgPassword).toBe("stock-generated-secret");
  });

  test("regression: literal ${DATABASE_PASSWORD} in older config.env falls back to DATABASE_PASSWORD", () => {
    const legacyConfig = [
      "DATABASE_PASSWORD=real-db-secret",
      "DATABASE_BACKUP_USERNAME=postgres",
      "DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}",
      "DATABASE_BACKUP_HOST=localhost",
      "DATABASE_BACKUP_PORT=5400",
      "DATABASE_BACKUP_NAME=oneuptimedb",
      "DATABASE_BACKUP_DIRECTORY=/Backups",
      "DATABASE_RESTORE_USERNAME=postgres",
      "DATABASE_RESTORE_PASSWORD=${DATABASE_PASSWORD}",
      "DATABASE_RESTORE_HOST=host.docker.internal",
      "DATABASE_RESTORE_PORT=5400",
      "DATABASE_RESTORE_NAME=oneuptimedb",
      "DATABASE_RESTORE_DIRECTORY=/Backups",
      "DATABASE_RESTORE_FILENAME=db-31.backup",
      "",
    ];

    const backupRun = runScript(BACKUP_PATH, { config: legacyConfig });
    expect(backupRun.status).toBe(0);
    expect(backupRun.pgPassword).toBe("real-db-secret");

    const restoreRun = runScript(RESTORE_PATH, {
      input: "y\n",
      config: legacyConfig,
    });
    expect(restoreRun.status).toBe(0);
    expect(restoreRun.pgPassword).toBe("real-db-secret");
  });

  test("absolute DATABASE_BACKUP_DIRECTORY and DATABASE_RESTORE_DIRECTORY are used as-is (not prefixed with pwd)", () => {
    const absDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-abs-bkp-"));

    try {
      const backupRun = runScript(BACKUP_PATH, {
        config: [
          "DATABASE_PASSWORD=secret",
          "DATABASE_BACKUP_USERNAME=postgres",
          "DATABASE_BACKUP_PASSWORD=",
          "DATABASE_BACKUP_HOST=localhost",
          "DATABASE_BACKUP_PORT=5400",
          "DATABASE_BACKUP_NAME=oneuptimedb",
          `DATABASE_BACKUP_DIRECTORY=${absDir}`,
          "",
        ],
      });

      expect(backupRun.status).toBe(0);
      expect(backupRun.databaseArguments).toContain(
        `--volume=${absDir}:/var/lib/postgresql/data`,
      );

      const dumpPath = path.join(absDir, "db-31.backup");
      fs.writeFileSync(dumpPath, "PGDMP");

      const restoreRun = runScript(RESTORE_PATH, {
        input: "y\n",
        skipDumpFixture: true,
        config: [
          "DATABASE_PASSWORD=secret",
          "DATABASE_RESTORE_USERNAME=postgres",
          "DATABASE_RESTORE_PASSWORD=",
          "DATABASE_RESTORE_HOST=host.docker.internal",
          "DATABASE_RESTORE_PORT=5400",
          "DATABASE_RESTORE_NAME=oneuptimedb",
          `DATABASE_RESTORE_DIRECTORY=${absDir}`,
          "DATABASE_RESTORE_FILENAME=db-31.backup",
          "",
        ],
      });

      expect(restoreRun.status).toBe(0);
      expect(restoreRun.databaseArguments).toContain(
        `--volume=${absDir}:/var/lib/postgresql/data`,
      );
    } finally {
      fs.rmSync(absDir, { recursive: true, force: true });
    }
  });

  test("restore.sh fails non-zero and NEVER prints 'Restore Completed' when pg_restore fails", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_RESTORE: "fail" },
    });

    expect(run.status).toBe(2);
    expect(run.stdout).not.toContain("Restore Completed");
    expect(run.stderr).toContain(
      "Restore failed at: Restoring the backup into a new database",
    );
    expect(run.stderr).toContain("pg_restore exited with 2");
  });

  test("restore.sh fails non-zero and NEVER prints 'Restore Completed' when the dump file is missing", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      extraConfig: ["DATABASE_RESTORE_FILENAME=db-05.backup"],
    });

    expect(run.status).toBe(1);
    expect(run.databaseCommand).toBe("");
    expect(run.stdout).not.toContain("Restore Completed");
    expect(run.stderr).toContain("backup file not found");
  });

  test("restore.sh header comment accurately states PostgreSQL must be running (not stopped)", () => {
    expect(restoreSource).not.toContain(
      "all database containers should be stopped",
    );
    expect(restoreSource).toContain("PostgreSQL MUST be running");
  });

  test("root package.json defines npm run restore", () => {
    const pkg = JSON.parse(read(path.join(REPO_ROOT, "package.json")));
    expect(pkg.scripts.restore).toBe("bash ./restore.sh");
  });

  test("both backup.sh and restore.sh remind the operator about ENCRYPTION_SECRET", () => {
    const backupRun = runScript(BACKUP_PATH);
    expect(backupRun.status).toBe(0);
    expect(backupRun.stdout).toContain("ENCRYPTION_SECRET");

    const restoreRun = runScript(RESTORE_PATH, { input: "y\n" });
    expect(restoreRun.status).toBe(0);
    expect(restoreRun.stdout).toContain("ENCRYPTION_SECRET");
  });

  test("backup.sh --with-clickhouse exports ClickHouse tables alongside PostgreSQL", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain("ClickHouse backup completed successfully:");
    expect(run.databaseCommand).toContain("clickhouse-client");
  });
});

/*
 * #12910: the ClickHouse part of a run changed backup.sh's exit status
 * alone, and the server heard pg_dump's outcome only, so Server Setup said
 * "Backed up with npm run backup." while every ClickHouse backup failed.
 * The report now says how it went - ok, failed, or skipped - beside
 * pg_dump's exit status, which stays PostgreSQL's.
 */
describe("backup.sh tells OneUptime how its ClickHouse part went (#12910)", () => {
  const nativeConfig = [
    "DATABASE_PASSWORD=notarealpassword",
    "DATABASE_BACKUP_HOST=localhost",
    "DATABASE_BACKUP_PORT=5432",
    "DATABASE_BACKUP_DIRECTORY=./Backups",
    "CLICKHOUSE_PASSWORD=ch-secret",
    "",
  ];

  const reported = (run) => {
    return {
      postgres: run.nodeArguments[1],
      clickhouse: run.nodeArguments[3],
    };
  };

  test("not asked for: skipped, and the run ends as it did", () => {
    const run = runScript(BACKUP_PATH);

    expect(run.status).toBe(0);
    expect(reported(run)).toEqual({
      postgres: "0",
      clickhouse: "--clickhouse=skipped",
    });
  });

  test("an export that finished: ok", () => {
    const run = runScript(BACKUP_PATH, { args: ["--with-clickhouse"] });

    expect(run.status).toBe(0);
    expect(reported(run)).toEqual({
      postgres: "0",
      clickhouse: "--clickhouse=ok",
    });
  });

  test("an export that failed: failed, beside pg_dump's success, and the run ends with an error", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
      env: { STUB_CH_EXPORT: "fail" },
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain("Backup completed successfully:");
    expect(run.stdout).toContain(
      "ClickHouse backup failed: could not list tables",
    );
    expect(reported(run)).toEqual({
      postgres: "0",
      clickhouse: "--clickhouse=failed",
    });
  });

  test("a native backup that finished: ok; one that failed, or had nowhere to go: failed", () => {
    const done = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=Disk('backups', 'manual')"],
      config: nativeConfig,
    });
    const failed = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=Disk('backups', 'fail')"],
      config: nativeConfig,
      env: { STUB_CH_NATIVE: "fail" },
    });
    const nowhere = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      config: nativeConfig,
    });

    expect(done.status).toBe(0);
    expect(reported(done).clickhouse).toBe("--clickhouse=ok");

    for (const run of [failed, nowhere]) {
      expect(run.status).toBe(1);
      expect(reported(run)).toEqual({
        postgres: "0",
        clickhouse: "--clickhouse=failed",
      });
    }
  });

  test("pg_dump failed first: ClickHouse was not backed up, which is skipped, and the dump's failure is what is said", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
      env: { STUB_DUMP: "fail" },
    });

    expect(run.status).toBe(1);
    expect(run.databaseCommand).not.toContain("clickhouse-client");
    expect(reported(run)).toEqual({
      postgres: "1",
      clickhouse: "--clickhouse=skipped",
    });
  });
});

describe("backup.sh native ClickHouse BACKUP DATABASE mode (#11754)", () => {
  const baseConfig = [
    "DATABASE_PASSWORD=notarealpassword",
    "DATABASE_BACKUP_USERNAME=postgres",
    "DATABASE_BACKUP_PASSWORD=",
    "DATABASE_BACKUP_HOST=localhost",
    "DATABASE_BACKUP_PORT=5432",
    "DATABASE_BACKUP_NAME=oneuptimedb",
    "DATABASE_BACKUP_DIRECTORY=./Backups",
    "CLICKHOUSE_DATABASE=oneuptime",
    "CLICKHOUSE_USER=default",
    "CLICKHOUSE_PASSWORD=ch-secret",
  ];

  test("--clickhouse-native-backup runs BACKUP DATABASE TO S3(...) with {DAY} expansion and hides credentials from logs", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      config: [
        ...baseConfig,
        "CLICKHOUSE_BACKUP_DESTINATION=S3('https://my-bucket.s3.amazonaws.com/oneuptime/ch-{DAY}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY')",
        "",
      ],
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "ClickHouse native backup completed successfully (S3).",
    );
    expect(run.stdout).not.toContain("AKIA_TEST_KEY");
    expect(run.stdout).not.toContain("SUPER_SECRET_S3_KEY");
    expect(run.stderr).not.toContain("SUPER_SECRET_S3_KEY");

    // Uses native BACKUP DATABASE SQL instead of streaming SELECT * over stdout,
    // given on clickhouse-client's standard input: the keys are on no command line (#12902).
    expect(run.clickhouseStatements).toEqual(
      expect.arrayContaining([
        expect.stringMatching(
          /^BACKUP DATABASE `oneuptime` EXCEPT TABLES [^\n]* TO S3\('https:\/\/my-bucket\.s3\.amazonaws\.com\/oneuptime\/ch-\d{2}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY'\) ASYNC$/,
        ),
      ]),
    );
    expect(run.databaseCommand).not.toContain("SUPER_SECRET_S3_KEY");
    expect(run.databaseCommand).not.toContain("AKIA_TEST_KEY");
    expect(run.databaseCommand).not.toContain("ch-secret");
    expect(run.databaseCommand).not.toContain("SELECT *");
    expect(run.databaseCommand).not.toContain("SHOW TABLES");
  });

  test("CLICKHOUSE_NATIVE_BACKUP=true with Disk(...) runs native backup with {TIMESTAMP} expansion", () => {
    const run = runScript(BACKUP_PATH, {
      config: [
        ...baseConfig,
        "CLICKHOUSE_NATIVE_BACKUP=true",
        "CLICKHOUSE_BACKUP_DESTINATION=Disk('backups', 'oneuptime-{TIMESTAMP}')",
        "",
      ],
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "ClickHouse native backup completed successfully (Disk).",
    );
    expect(run.clickhouseStatements).toEqual(
      expect.arrayContaining([
        expect.stringMatching(
          /^BACKUP DATABASE `oneuptime` EXCEPT TABLES [^\n]* TO Disk\('backups', 'oneuptime-\d{8}T\d{6}Z'\) ASYNC$/,
        ),
      ]),
    );
  });

  test("--clickhouse-native-backup=<destination> accepts inline destination argument", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=Disk('backups', 'manual')"],
      config: [...baseConfig, ""],
    });

    expect(run.status).toBe(0);
    expect(run.clickhouseStatements).toEqual(
      expect.arrayContaining([
        expect.stringMatching(
          /^BACKUP DATABASE `oneuptime` EXCEPT TABLES [^\n]* TO Disk\('backups', 'manual'\) ASYNC$/,
        ),
      ]),
    );
  });

  test("--clickhouse-native-backup fails non-zero when CLICKHOUSE_BACKUP_DESTINATION is missing", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      config: [...baseConfig, ""],
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain("CLICKHOUSE_BACKUP_DESTINATION is not set");
    expect(run.clickhouseStatements.join("\n")).not.toContain(
      "BACKUP DATABASE",
    );
  });

  test("rejects unsafe CLICKHOUSE_BACKUP_DESTINATION containing semicolons or unknown engines", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      config: [
        ...baseConfig,
        "CLICKHOUSE_BACKUP_DESTINATION=Disk('backups', 'x'); DROP DATABASE oneuptime",
        "",
      ],
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      "must be a valid ClickHouse backup destination",
    );
    expect(run.clickhouseStatements.join("\n")).not.toContain(
      "BACKUP DATABASE",
    );
  });

  test("fails non-zero when ClickHouse native BACKUP DATABASE exits non-zero", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=Disk('backups', 'fail')"],
      config: [...baseConfig, ""],
      env: { STUB_CH_NATIVE: "fail" },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      "ClickHouse native backup failed with exit code 3",
    );
  });
});

/*
 * #12909: Security Events' address vault and user vault keep who an address
 * or a user was for 30 days only, and obey erasure requests (#10506). The
 * Enterprise backup leaves them out; npm run backup saved them in both of
 * its modes, so its backups kept them past 30 days, and a restore brought
 * back what an erasure request had deleted.
 */
describe("ClickHouse backups leave out Security Events' vaults (#12909)", () => {
  const ANALYTICS_TABLE_NAME_PATH = path.join(
    REPO_ROOT,
    "packages",
    "Common",
    "Types",
    "AnalyticsDatabase",
    "AnalyticsTableName.ts",
  );
  const VAULTS = [
    "SecurityAddressVaultV1Local",
    "SecurityAddressVaultV1",
    "SecurityUserVaultV1Local",
    "SecurityUserVaultV1",
  ];

  /** CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP, as AnalyticsTableName.ts lists it. */
  const excludedByTheProduct = () => {
    const listed =
      /export const CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP: ReadonlyArray<string> = \[([^\]]*)\];/.exec(
        fs.readFileSync(ANALYTICS_TABLE_NAME_PATH, "utf8"),
      );

    expect(listed).not.toBeNull();
    return [...listed[1].matchAll(/"([^"]+)"/g)].map((match) => {
      return match[1];
    });
  };

  /** BACKUP_CLICKHOUSE_EXCLUDED_TABLES, as bash reads it once the library is sourced. */
  const excludedByTheScripts = () => {
    const result = spawnSync(
      "bash",
      [
        "--norc",
        "-c",
        `. ${JSON.stringify(CLICKHOUSE_LIBRARY_PATH)}\nprintf '%s\\n' "\${BACKUP_CLICKHOUSE_EXCLUDED_TABLES[@]}"`,
      ],
      { encoding: "utf8" },
    );

    expect(result.status).toBe(0);
    return result.stdout.split("\n").filter(Boolean);
  };

  test("backup.sh's list is CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP, the one the Enterprise backup leaves out", () => {
    expect(excludedByTheProduct()).toEqual(expect.arrayContaining(VAULTS));
    expect(excludedByTheScripts()).toEqual(excludedByTheProduct());
  });

  test("--with-clickhouse writes no file for them, and the other tables' files as before", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
      env: {
        STUB_CH_TABLES: [
          "LogItemV3Local:ReplicatedMergeTree",
          "SecurityAddressVaultV1Local:ReplicatedReplacingMergeTree",
          "SecurityAddressVaultV1:Distributed",
          "SecurityUserVaultV1Local:ReplicatedReplacingMergeTree",
          "SecurityUserVaultV1:Distributed",
        ].join(" "),
      },
    });
    const exported = run.backupFiles.filter((file) => {
      return file.startsWith("clickhouse-");
    });

    expect(run.status).toBe(0);
    expect(
      exported.map((file) => {
        return file.replace(/^clickhouse-[^/]+\//, "");
      }),
    ).toEqual(["LogItemV3Local.ddl", "LogItemV3Local.native"]);
    for (const vault of VAULTS) {
      expect(run.databaseCommand).not.toContain(vault);
    }
  });

  test("the native BACKUP DATABASE statement leaves the four out with EXCEPT TABLES, after the database's name, where ClickHouse takes it", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=File('clickhouse-manual/')"],
    });

    expect(run.status).toBe(0);
    expect(run.clickhouseStatements).toContain(
      "BACKUP DATABASE `oneuptime` EXCEPT TABLES `SecurityAddressVaultV1Local`, `SecurityAddressVaultV1`, `SecurityUserVaultV1Local`, `SecurityUserVaultV1` TO File('clickhouse-manual/') ASYNC",
    );
  });

  test("restore.sh --with-clickhouse leaves out the vaults an export made before held: what an erasure deleted stays deleted", () => {
    const run = runScript(RESTORE_PATH, {
      args: ["--with-clickhouse"],
      input: "y\n",
      files: {
        "Backups/clickhouse-31/LogItem.ddl":
          "CREATE TABLE oneuptime.LogItem\n(\n    `id` String\n)\nENGINE = MergeTree\nORDER BY id\n",
        "Backups/clickhouse-31/LogItem.native": "NATIVE_DATA",
        "Backups/clickhouse-31/SecurityUserVaultV1Local.ddl":
          "CREATE TABLE oneuptime.SecurityUserVaultV1Local\n(\n    `token` String\n)\nENGINE = MergeTree\nORDER BY token\n",
        "Backups/clickhouse-31/SecurityUserVaultV1Local.native": "VAULT_ROWS",
      },
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "Left out SecurityUserVaultV1Local: Security Events' vaults are never restored.",
    );
    expect(run.databaseCommand).toMatch(/INSERT INTO \S*`LogItem` /);
    expect(run.databaseCommand).not.toMatch(/SecurityUserVaultV1Local/);
  });
});

/*
 * #12901: OneUptime keeps a model's rows in ClickHouse in a <Table>Local
 * table, reads and writes them through a <Table> Distributed table, and an
 * <Aggregate>_mv view adds to <Aggregate>Local what reaches the table it
 * reads. backup.sh --with-clickhouse saved every name SHOW TABLES listed,
 * and restore.sh dropped, made and inserted into each of them in turn: rows
 * went in again through the Distributed tables and the views, so
 * aggregates came back counted more than once, and a table that failed
 * left ClickHouse partly restored. The export now holds each table that
 * holds rows once, and the restore puts them into a new database beside
 * ClickHouse's, which takes its place only once they are all in.
 * Tests/Ops/ClickhouseBackupRuntime.test.js runs both against a real
 * ClickHouse.
 */
describe("backup.sh --with-clickhouse exports each table that holds rows once (#12901)", () => {
  /** The files of the run's ClickHouse export, by their names in it. */
  const exportedBy = (run) => {
    return run.backupFiles
      .filter((file) => {
        return file.startsWith("clickhouse-");
      })
      .map((file) => {
        return file.replace(/^clickhouse-[^/]+\//, "");
      });
  };

  test("the tables that hold rows, and no file for a Distributed table or a view", () => {
    const run = runScript(BACKUP_PATH, { args: ["--with-clickhouse"] });
    const written = path.posix.basename(run.nodeArguments[2]);

    expect(run.status).toBe(0);
    expect(run.backups).toEqual([exportOf(written), written].sort());
    expect(exportedBy(run)).toEqual([
      "LogCountBaselineLocal.ddl",
      "LogCountBaselineLocal.native",
      "LogItemV3Local.ddl",
      "LogItemV3Local.native",
    ]);
    expect(run.stdout).toContain(
      `ClickHouse backup completed successfully: ${run.directory}/Backups/${exportOf(written)} (2 tables, each once;`,
    );
    expect(run.clickhouseStatements).toContain(
      "SELECT * FROM `oneuptime`.`LogItemV3Local` FORMAT Native",
    );
  });

  test("an export ClickHouse stops half way is deleted, so no restore takes it for one, and the run fails", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
      env: {
        STUB_CH_FAIL_AT: "FROM `oneuptime`.`LogItemV3Local` FORMAT Native",
      },
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      "ClickHouse backup failed: ClickHouse did not export LogItemV3Local, and the export was deleted.",
    );
    expect(exportedBy(run)).toEqual([]);
    expect(run.nodeArguments[3]).toBe("--clickhouse=failed");
  });

  test("a folder without room for the rows, which the export writes uncompressed, is refused before anything is written", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
      env: {
        STUB_CH_BYTES: String(10 * 1024 * 1024 * 1024),
        STUB_DF_AVAILABLE_KB: String(1024 * 1024),
      },
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain("Backup completed successfully:");
    expect(run.stdout).toContain("ClickHouse backup refused: ");
    expect(run.stdout).toContain(
      "has 1.0 GB free, and ClickHouse's tables come to 10.0 GB uncompressed, which the export writes as they are, so it needs about 12.0 GB.",
    );
    expect(exportedBy(run)).toEqual([]);
    expect(
      run.clickhouseStatements.filter((statement) => {
        return statement.includes("FORMAT Native");
      }),
    ).toEqual([]);
    expect(run.nodeArguments[3]).toBe("--clickhouse=failed");
  });

  test("the password goes to clickhouse-client in its environment, never on a command line", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--with-clickhouse"],
      extraConfig: ["CLICKHOUSE_PASSWORD=ch-secret-password"],
    });

    expect(run.status).toBe(0);
    expect(run.clickhousePasswords.length).toBeGreaterThan(0);
    expect(new Set(run.clickhousePasswords)).toEqual(
      new Set(["ch-secret-password"]),
    );
    expect(run.databaseArguments.join(" ")).not.toContain("ch-secret-password");
  });

  test("a good run deletes, with a dump it no longer keeps, what an export stopped half way left beside it", () => {
    const old = dumpName(daysAgo(20), "18.2.0");
    const run = runScript(BACKUP_PATH, {
      files: {
        [`Backups/${old}`]: "PGDMP",
        [`Backups/${exportOf(old)}.partial/LogItemV3Local.ddl`]:
          "CREATE TABLE LogItemV3Local",
      },
      extraConfig: ["BACKUP_KEEP_DAYS=7"],
    });

    expect(run.status).toBe(0);
    expect(
      run.backups.filter((name) => {
        return name.startsWith("clickhouse-");
      }),
    ).toEqual([]);
  });
});

describe("restore.sh --with-clickhouse restores beside ClickHouse's database, then switches (#12901)", () => {
  // An export made before #12901: the Distributed tables and the view are in it too.
  const EXPORT = {
    "Backups/clickhouse-31/LogItemV3Local.ddl":
      "CREATE TABLE oneuptime.LogItemV3Local\n(\n    `projectId` String\n)\nENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\nORDER BY projectId\n",
    "Backups/clickhouse-31/LogItemV3Local.native": "LOG_ROWS",
    "Backups/clickhouse-31/LogItemV3.ddl":
      "CREATE TABLE oneuptime.LogItemV3\n(\n    `projectId` String\n)\nENGINE = Distributed('oneuptime', 'oneuptime', 'LogItemV3Local', cityHash64(projectId))\n",
    "Backups/clickhouse-31/LogItemV3.native": "LOG_ROWS",
    "Backups/clickhouse-31/LogCountBaselineLocal.ddl":
      "CREATE TABLE oneuptime.LogCountBaselineLocal\n(\n    `projectId` String,\n    `logCountState` AggregateFunction(count)\n)\nENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\nORDER BY projectId\n",
    "Backups/clickhouse-31/LogCountBaselineLocal.native": "COUNT_ROWS",
    "Backups/clickhouse-31/LogCountBaseline_mv.ddl":
      "CREATE MATERIALIZED VIEW oneuptime.LogCountBaseline_mv TO oneuptime.LogCountBaselineLocal\n(\n    `projectId` String\n)\nAS SELECT projectId, countState() AS logCountState FROM oneuptime.LogItemV3Local GROUP BY projectId\n",
    "Backups/clickhouse-31/LogCountBaseline_mv.native": "COUNT_ROWS",
  };
  const RESTORED = /`oneuptime_restore_(\d{14})`/;

  const restore = (options) => {
    return runScript(RESTORE_PATH, {
      args: ["--with-clickhouse"],
      input: "y\n",
      files: EXPORT,
      ...(options || {}),
    });
  };

  /** What the run asked ClickHouse to change, with the restore's time as <t>. */
  const changesTo = (run) => {
    return run.clickhouseStatements
      .filter((statement) => {
        return /^(CREATE|INSERT|DROP|RENAME)|^CREATE MATERIALIZED VIEW/.test(
          statement,
        );
      })
      .map((statement) => {
        return statement
          .replace(/_restore_\d{14}/g, "_restore_<t>")
          .replace(/_old_\d{14}/g, "_old_<t>")
          .replace(/UUID '[0-9a-f-]{36}'/, "UUID '<uuid>'")
          .split("\n")[0];
      });
  };

  test("it says, before it asks, that ClickHouse is restored beside its database and then takes its place", () => {
    const run = restore({ input: "n\n" });

    expect(run.status).toBe(1);
    expect(run.stdout).toMatch(
      /- ClickHouse's tables are restored from the export beside the backup into a new ClickHouse database, oneuptime_restore_\d{14}, each table that holds rows once\./,
    );
    expect(run.stdout).toMatch(
      /- That takes the place of ClickHouse's oneuptime, which is kept as oneuptime_old_\d{14}, without its materialized views\./,
    );
    expect(run.stdout).toContain(
      "with oneuptime migrate, which makes ClickHouse's Distributed tables and views again.",
    );
    expect(run.stdout).toContain(
      "If a step fails, oneuptimedb and ClickHouse's oneuptime stay as they are.",
    );
    expect(changesMade(run)).toEqual([]);
  });

  test("each table that holds rows goes into a new database once; then the views are dropped, the database set aside, and the restored one takes its name, before npm run migrate", () => {
    const run = restore();

    expect(run.status).toBe(0);
    expect(changesTo(run)).toEqual([
      "CREATE DATABASE `oneuptime_restore_<t>`",
      "CREATE TABLE `oneuptime_restore_<t>`.`LogCountBaselineLocal` UUID '<uuid>'",
      "INSERT INTO `oneuptime_restore_<t>`.`LogCountBaselineLocal` FORMAT Native",
      "CREATE TABLE `oneuptime_restore_<t>`.`LogItemV3Local` UUID '<uuid>'",
      "INSERT INTO `oneuptime_restore_<t>`.`LogItemV3Local` FORMAT Native",
      "DROP TABLE IF EXISTS `oneuptime`.`LogCountBaseline_mv` SYNC",
      "RENAME DATABASE `oneuptime` TO `oneuptime_old_<t>`",
      "RENAME DATABASE `oneuptime_restore_<t>` TO `oneuptime`",
    ]);

    // Its CREATE statement as the export holds it, in the new database.
    const created = run.clickhouseStatements.find((statement) => {
      return statement.includes("`.`LogItemV3Local` UUID ");
    });
    expect(created).toMatch(
      /^CREATE TABLE `oneuptime_restore_\d{14}`\.`LogItemV3Local` UUID '[0-9a-f-]{36}'\n\(\n {4}`projectId` String\n\)\nENGINE = ReplicatedMergeTree\('\/clickhouse\/tables\/\{uuid\}\/\{shard\}', '\{replica\}'\)\nORDER BY projectId$/,
    );

    // Each block as exported: deduplicated against nothing, into any number of partitions, at once.
    expect(run.databaseCommand).toContain(
      "--deduplicate_insert=disable --max_partitions_per_insert_block=0 --async_insert=0 --query=INSERT INTO",
    );

    // ClickHouse switched before npm run migrate makes its Distributed tables and views.
    const switched = run.calls.findIndex((call) => {
      return /RENAME DATABASE `oneuptime_restore_\d{14}` TO `oneuptime`/.test(
        call,
      );
    });
    const migrated = run.calls.findIndex((call) => {
      return call.endsWith(" app migrate");
    });
    expect(switched).toBeGreaterThan(-1);
    expect(switched).toBeLessThan(migrated);

    expect(run.stdout).toMatch(
      /ClickHouse's oneuptime holds the export clickhouse-31\. Its database from before the restore is kept as oneuptime_old_\d{14}, without its materialized views\./,
    );
    expect(run.stdout).toMatch(
      /docker compose exec clickhouse clickhouse-client --query 'DROP DATABASE `oneuptime_old_\d{14}` SYNC'/,
    );
  });

  test("a table ClickHouse does not take leaves ClickHouse as it was: the new database is dropped, and nothing renamed", () => {
    const run = restore({
      env: { STUB_CH_FAIL_AT: "INSERT INTO" },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toMatch(
      /Restore failed at: Restoring ClickHouse into a new database, oneuptime_restore_\d{14}\./,
    );
    expect(run.stdout).toContain(
      "ClickHouse did not take the rows of LogCountBaselineLocal.",
    );
    expect(run.stderr).toMatch(
      /The new ClickHouse database oneuptime_restore_\d{14} was dropped\. ClickHouse's oneuptime was not changed\./,
    );
    expect(run.stderr).toContain("oneuptimedb was not changed.");
    expect(changesTo(run).slice(-1)[0]).toBe(
      "DROP DATABASE IF EXISTS `oneuptime_restore_<t>` SYNC",
    );
    expect(
      changesTo(run).filter((change) => {
        return change.startsWith("RENAME");
      }),
    ).toEqual([]);
    expect(run.npmCommand).toBe("");
    expect(run.calls).toContain("docker compose start app ingress");
  });

  test("a rename ClickHouse refuses at the switch puts its database back, with its views", () => {
    const run = restore({
      env: { STUB_CH_FAIL_AT: "RENAME DATABASE `oneuptime_restore_" },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      "Restore failed at: Switching ClickHouse's oneuptime to the restored database.",
    );
    expect(changesTo(run).slice(-5)).toEqual([
      "RENAME DATABASE `oneuptime` TO `oneuptime_old_<t>`",
      "RENAME DATABASE `oneuptime_restore_<t>` TO `oneuptime`",
      "RENAME DATABASE `oneuptime_old_<t>` TO `oneuptime`",
      "CREATE MATERIALIZED VIEW IF NOT EXISTS oneuptime.LogCountBaseline_mv TO oneuptime.LogCountBaselineLocal AS SELECT 1;",
      "DROP DATABASE IF EXISTS `oneuptime_restore_<t>` SYNC",
    ]);
    expect(run.stderr).toMatch(
      /The new ClickHouse database oneuptime_restore_\d{14} was dropped\. ClickHouse's oneuptime was not changed\./,
    );
  });

  test("a migration that fails after the switch switches ClickHouse back: its database takes its name again, with its views", () => {
    const run = restore({ env: { STUB_MIGRATE_EXIT: "1" } });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain("Restore failed at: Bringing ");
    expect(changesTo(run).slice(-5)).toEqual([
      "DROP TABLE IF EXISTS `oneuptime`.`LogCountBaseline_mv` SYNC",
      "RENAME DATABASE `oneuptime` TO `oneuptime_restore_<t>`",
      "RENAME DATABASE `oneuptime_old_<t>` TO `oneuptime`",
      "CREATE MATERIALIZED VIEW IF NOT EXISTS oneuptime.LogCountBaseline_mv TO oneuptime.LogCountBaselineLocal AS SELECT 1;",
      "DROP DATABASE IF EXISTS `oneuptime_restore_<t>` SYNC",
    ]);
    expect(run.stderr).toContain(
      "ClickHouse's oneuptime is back as it was, with its views, and the restored one was dropped.",
    );
    expect(run.stderr).toContain("oneuptimedb was not changed.");
  });

  test("a switch back ClickHouse refuses says what to run by hand, and drops nothing but the restored copy", () => {
    const run = restore({
      env: {
        STUB_MIGRATE_EXIT: "1",
        STUB_CH_FAIL_AT: "RENAME DATABASE `oneuptime_old_",
      },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      "ClickHouse did not switch back: its error is above.",
    );
    expect(run.stderr).toMatch(
      /While oneuptime_old_\d{14} is there, it is ClickHouse's database from before the restore\. To put it back, with OneUptime stopped, run docker compose exec clickhouse clickhouse-client --query 'RENAME DATABASE `oneuptime` TO `oneuptime_restore_\d{14}`'/,
    );
    expect(
      changesTo(run).filter((change) => {
        return change.startsWith("DROP DATABASE");
      }),
    ).toEqual([]);
  });

  test("OneUptime that does not start on the restored data gets ClickHouse's database back too, and the restored one is kept", () => {
    const run = restore({ env: { STUB_NPM_EXIT: "1" } });

    expect(run.status).toBe(1);
    expect(changesTo(run).slice(-4)).toEqual([
      "DROP TABLE IF EXISTS `oneuptime`.`LogCountBaseline_mv` SYNC",
      "RENAME DATABASE `oneuptime` TO `oneuptime_restore_<t>`",
      "RENAME DATABASE `oneuptime_old_<t>` TO `oneuptime`",
      "CREATE MATERIALIZED VIEW IF NOT EXISTS oneuptime.LogCountBaseline_mv TO oneuptime.LogCountBaselineLocal AS SELECT 1;",
    ]);
    expect(run.stderr).toMatch(
      /ClickHouse's oneuptime from before the restore is back too, with its views\. The restored one is kept as oneuptime_restore_\d{14}\./,
    );
  });

  test("it is checked before it asks: without an export, with a ClickHouse that does not answer, or into a database OneUptime does not use, nothing changes", () => {
    const withoutExport = runScript(RESTORE_PATH, {
      args: ["--with-clickhouse"],
      input: "y\n",
    });
    const down = restore({ env: { STUB_CH_DOWN: "1" } });
    const elsewhere = restore({
      extraConfig: ["DATABASE_RESTORE_NAME=copy_of_oneuptime"],
    });

    expect(withoutExport.stderr).toContain(
      "There is no ClickHouse export beside the backup:",
    );
    expect(down.stderr).toContain(
      "ClickHouse does not answer. Check that it is running (docker compose up -d clickhouse)",
    );
    expect(elsewhere.stderr).toContain(
      "--with-clickhouse restores ClickHouse with the database OneUptime runs on, oneuptimedb, and DATABASE_RESTORE_NAME is copy_of_oneuptime.",
    );
    for (const run of [withoutExport, down, elsewhere]) {
      expect(run.status).toBe(1);
      expect(run.stderr).toContain("Restore failed at: Checking ClickHouse.");
      expect(run.stderr).toContain("ClickHouse's oneuptime was not changed.");
      expect(run.stdout).not.toContain("Do you want to restore");
      expect(changesMade(run)).toEqual([]);
    }
  });
});

/*
 * #12902: backup.sh --clickhouse-native-backup gave BACKUP DATABASE to
 * clickhouse-client on its command line - an S3 destination's keys with it,
 * for ps to show - and waited there for a backup of much telemetry to end.
 * Its examples did not work on Docker Compose: its ClickHouse declares no
 * disk for Disk('backups', ...) to name, and {DAY} came round again a month
 * on, to a backup ClickHouse writes over none of. Nothing restored it. The
 * statement now goes on standard input, runs in the background and is
 * followed in system.backups; File('clickhouse-{BACKUP}/') works as it is;
 * a record beside the dump says where the backup went; and
 * restore.sh --clickhouse-native-restore restores it as the export is
 * restored: beside ClickHouse's database, then in its place.
 */
describe("ClickHouse's native backup is made, followed and restored (#12902)", () => {
  const VAULTS_LEFT_OUT =
    "EXCEPT TABLES `SecurityAddressVaultV1Local`, `SecurityAddressVaultV1`, `SecurityUserVaultV1Local`, `SecurityUserVaultV1`";
  const S3_DESTINATION =
    "S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY')";
  const SECRETS = ["AKIA_TEST_KEY", "SUPER_SECRET_S3_KEY", "ch-secret"];

  /** The dump a backup.sh run wrote, and {BACKUP}: its name without db- and .backup. */
  const writtenBy = (run) => {
    const dump = path.posix.basename(run.nodeArguments[2]);
    return { dump, backup: dump.slice("db-".length, -".backup".length) };
  };

  /** What the record beside `dump` says, or undefined when there is none. */
  const recordOf = (run, dump) => {
    const file = run.backupContents[`${exportOf(dump)}/native-backup.txt`];
    return file === undefined ? undefined : file.toString("utf8");
  };

  /** No secret on a command line the run started, nor in what it said. */
  const expectNoSecretShown = (run) => {
    for (const secret of SECRETS) {
      expect(run.calls.join("\n")).not.toContain(secret);
      expect(run.stdout).not.toContain(secret);
      expect(run.stderr).not.toContain(secret);
    }
  };

  /** Runs `script` in bash, BackupDumps.sh and BackupClickhouse.sh sourced. */
  const withClickhouseLibrary = (script, env) => {
    const result = spawnSync(
      "bash",
      [
        "--norc",
        "-c",
        `set -euo pipefail\n. ${JSON.stringify(DUMPS_LIBRARY_PATH)}\n. ${JSON.stringify(CLICKHOUSE_LIBRARY_PATH)}\n${script}`,
      ],
      { encoding: "utf8", env: Object.assign({}, process.env, env || {}) },
    );

    return { status: result.status, stdout: result.stdout || "" };
  };

  // What backup.sh records beside db-31.backup when it backs ClickHouse up to File('clickhouse-31/').
  const RECORD = [
    "# The native ClickHouse backup made with this dump (#12902), without its keys.",
    "database=oneuptime",
    "engine=File",
    "backup=31",
    "day=31",
    "timestamp=20261231T021500Z",
    "destination=File('clickhouse-31/')",
    "",
  ].join("\n");

  /** restore.sh --clickhouse-native-restore of db-31.backup, its record beside it. */
  const nativeRestore = (options) => {
    const settings = options || {};
    return runScript(RESTORE_PATH, {
      args: ["--clickhouse-native-restore"],
      input: "y\n",
      files: { "Backups/clickhouse-31/native-backup.txt": RECORD },
      ...settings,
      env: {
        // The database restored: what a backup of OneUptime's holds, but its view.
        STUB_CH_TABLES:
          "LogCountBaseline:Distributed LogCountBaselineLocal:ReplicatedAggregatingMergeTree LogItemV3:Distributed LogItemV3Local:ReplicatedMergeTree",
        ...(settings.env || {}),
      },
    });
  };

  /** What the run asked ClickHouse to make or change, with the restore's time as <t>. */
  const changesTo = (run) => {
    return run.clickhouseStatements
      .filter((statement) => {
        return /^(CREATE|INSERT|DROP|RENAME|RESTORE|BACKUP) /.test(statement);
      })
      .map((statement) => {
        return statement
          .replace(/_restore_\d{14}/g, "_restore_<t>")
          .replace(/_old_\d{14}/g, "_old_<t>")
          .split("\n")[0];
      });
  };

  test("File('clickhouse-{BACKUP}/') backs ClickHouse up in its own volume under the dump's name, followed until it is made, and the record beside the dump says where", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=File('clickhouse-{BACKUP}/')"],
    });
    const { dump, backup } = writtenBy(run);
    const destination = `File('clickhouse-${backup}/')`;

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      `Starting native ClickHouse backup for database oneuptime to ${destination}....`,
    );
    expect(run.stdout).toContain(
      "ClickHouse native backup completed successfully (File).",
    );

    // Whether ClickHouse's disk has room for it first; then the backup, in the background, followed in system.backups.
    const statements = run.clickhouseStatements;
    const started = statements.indexOf(
      `BACKUP DATABASE \`oneuptime\` ${VAULTS_LEFT_OUT} TO ${destination} ASYNC`,
    );
    expect(started).toBeGreaterThan(
      statements.findIndex((statement) => {
        return statement.includes("sum(bytes_on_disk)");
      }),
    );
    expect(statements.slice(started + 1)).toContain(
      "SELECT status, error FROM system.backups WHERE id = '8d7e6f5a-0b1c-4d2e-9f30-415263748596' FORMAT TSVRaw",
    );

    // Beside the dump, the record a restore finds it by, and no export.
    expect(
      run.backupFiles.filter((file) => {
        return file.startsWith("clickhouse-");
      }),
    ).toEqual([`${exportOf(dump)}/native-backup.txt`]);
    const record = recordOf(run, dump);
    expect(record).toContain("\ndatabase=oneuptime\nengine=File\n");
    expect(record).toContain(
      `\nbackup=${backup}\nday=${DATED_DUMP_NAME.exec(dump)[3]}\n`,
    );
    expect(record).toMatch(/\ntimestamp=\d{8}T\d{6}Z\n/);
    expect(record).toContain(`\ndestination=${destination}\n`);
  });

  test("an S3 backup's keys are on no command line and in nothing it says, even when ClickHouse fails it, and its record keeps none", () => {
    const config = [
      "CLICKHOUSE_PASSWORD=ch-secret",
      `CLICKHOUSE_BACKUP_DESTINATION=${S3_DESTINATION}`,
    ];
    const made = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      extraConfig: config,
    });
    const refused = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      extraConfig: config,
      env: {
        STUB_CH_NATIVE: "fail",
        STUB_CH_BACKUP_ERROR:
          "Code: 36. DB::Exception: No such key AKIA_TEST_KEY:SUPER_SECRET_S3_KEY. (BAD_ARGUMENTS)",
      },
    });
    const failed = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      extraConfig: config,
      env: {
        STUB_CH_NATIVE: "async-fail",
        STUB_CH_BACKUP_ERROR:
          "Code: 499. DB::Exception: Access Denied for AKIA_TEST_KEY with SUPER_SECRET_S3_KEY. (S3_ERROR)",
      },
    });

    expect(made.status).toBe(0);
    expect(made.stdout).toContain(
      "Starting native ClickHouse backup for database oneuptime to S3(...)....",
    );
    expect(made.stdout).toContain(
      "ClickHouse native backup completed successfully (S3).",
    );
    // The statement holds them, given on clickhouse-client's standard input.
    expect(made.clickhouseStatements).toContain(
      `BACKUP DATABASE \`oneuptime\` ${VAULTS_LEFT_OUT} TO S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-${writtenBy(made).backup}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY') ASYNC`,
    );
    const record = recordOf(made, writtenBy(made).dump);
    expect(record).toContain("\nengine=S3\n");
    expect(record).not.toContain("destination=");

    expect(refused.status).toBe(1);
    expect(refused.stderr).toContain(
      "Code: 36. DB::Exception: No such key [HIDDEN]:[HIDDEN]. (BAD_ARGUMENTS)",
    );
    expect(refused.stderr).toContain(
      "ClickHouse native backup failed with exit code 3: ClickHouse did not start it, and says why above.",
    );
    expect(refused.stderr).not.toContain("(query:");

    expect(failed.status).toBe(1);
    expect(failed.stderr).toContain(
      "Code: 499. DB::Exception: Access Denied for [HIDDEN] with [HIDDEN]. (S3_ERROR) (BACKUP_FAILED)",
    );
    expect(failed.stderr).toContain(
      "ClickHouse native backup failed: ClickHouse did not make it, and says why above.",
    );
    expect(failed.stderr).not.toContain("Stack trace");

    for (const run of [made, refused, failed]) {
      expectNoSecretShown(run);
      expect([...new Set(run.clickhousePasswords)]).toEqual(["ch-secret"]);
    }
    for (const run of [refused, failed]) {
      expect(recordOf(run, writtenBy(run).dump)).toBeUndefined();
    }
  });

  test("a destination ClickHouse would write over, or a disk Docker Compose's ClickHouse does not declare, says what to set instead", () => {
    const again = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=File('clickhouse-{DAY}/')"],
      env: {
        STUB_CH_NATIVE: "async-fail",
        STUB_CH_BACKUP_ERROR:
          "Code: 598. DB::Exception: Backup File('clickhouse-04/') already exists. (BACKUP_ALREADY_EXISTS)",
      },
    });
    const disk = runScript(BACKUP_PATH, {
      args: [
        "--clickhouse-native-backup=Disk('backups', 'clickhouse-{BACKUP}')",
      ],
      env: {
        STUB_CH_NATIVE: "fail",
        STUB_CH_BACKUP_ERROR:
          "Code: 36. DB::Exception: The 'backups.allowed_disk' configuration parameter is not set, cannot use 'Disk' backup engine. (INVALID_CONFIG_PARAMETER)",
      },
    });

    expect(again.status).toBe(1);
    expect(again.stderr).toContain("(BACKUP_ALREADY_EXISTS) (BACKUP_FAILED)");
    expect(again.stderr).toContain(
      "ClickHouse writes over no backup: put {BACKUP}, the dump's name, in CLICKHOUSE_BACKUP_DESTINATION, which gives each backup a place of its own, such as File('clickhouse-{BACKUP}/'). {DAY} comes round again a month later.",
    );
    expect(disk.status).toBe(1);
    expect(disk.stderr).toContain(
      "Docker Compose's ClickHouse declares no disk for Disk(...) to name: set CLICKHOUSE_BACKUP_DESTINATION to File('clickhouse-{BACKUP}/'), which it writes in its own volume, or to S3(...).",
    );
  });

  test("a File backup ClickHouse's disk has no room for is refused before it starts; one to S3 takes none of it", () => {
    const tight = {
      STUB_CH_BYTES_ON_DISK: String(10 * 1024 ** 3),
      STUB_CH_FREE: String(1024 ** 3),
    };
    const file = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=File('clickhouse-{BACKUP}/')"],
      env: tight,
    });
    const s3 = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      extraConfig: [`CLICKHOUSE_BACKUP_DESTINATION=${S3_DESTINATION}`],
      env: tight,
    });

    expect(file.status).toBe(1);
    expect(file.stderr).toContain(
      "ClickHouse native backup refused: ClickHouse's disk has 1.0 GB free, and its database oneuptime takes 10.0 GB, which a File(...) backup copies onto the same disk, so it needs about 12.0 GB. Free some space there, or back ClickHouse up to S3(...).",
    );
    expect(file.clickhouseStatements.join("\n")).not.toContain(
      "BACKUP DATABASE",
    );
    expect(s3.status).toBe(0);
    expect(s3.clickhouseStatements.join("\n")).not.toContain("bytes_on_disk");
  });

  test("a dump deleted after BACKUP_KEEP_DAYS takes its File backup out of ClickHouse's volume with it; one elsewhere is left where it is kept", () => {
    const earlier = [1, 2, 3, 4, 5, 6, 7, 8, 9].map((days) => {
      return dumpName(daysAgo(days), "18.2.0");
    });
    const oldest = earlier[earlier.length - 1];
    const recordFor = (name) => {
      const backup = name.slice("db-".length, -".backup".length);
      return [
        "database=oneuptime",
        name === oldest ? "engine=S3" : "engine=File",
        `backup=${backup}`,
        ...(name === oldest
          ? []
          : [`destination=File('clickhouse-${backup}/')`]),
        "",
      ].join("\n");
    };
    const run = runScript(BACKUP_PATH, {
      files: Object.fromEntries(
        earlier.flatMap((name) => {
          return [
            [`Backups/${name}`, "PGDMP"],
            [`Backups/${exportOf(name)}/native-backup.txt`, recordFor(name)],
          ];
        }),
      ),
      extraConfig: ["BACKUP_KEEP_DAYS=7"],
    });
    const written = writtenBy(run).dump;
    const deleted = earlier.filter((name) => {
      return dayOfDump(name) <= dayOfDump(written) - 7;
    });

    expect(run.status).toBe(0);
    expect(deleted).toContain(oldest);
    expect(
      run.calls
        .filter((call) => {
          return call.startsWith("docker compose exec -T clickhouse rm ");
        })
        .sort(),
    ).toEqual(
      deleted
        .filter((name) => {
          return name !== oldest;
        })
        .map((name) => {
          return `docker compose exec -T clickhouse rm -rf -- /var/lib/clickhouse/backups/${exportOf(name)}`;
        })
        .sort(),
    );
    expect(run.stdout).toContain(
      `Deleted its native ClickHouse backup, File('${exportOf(deleted[0])}/').`,
    );
    expect(
      run.backups.filter((name) => {
        return name.startsWith("clickhouse-");
      }),
    ).toEqual(
      earlier
        .filter((name) => {
          return !deleted.includes(name);
        })
        .map(exportOf)
        .sort(),
    );
  });

  test("a File backup's folder is one under ClickHouse's backups folder, or none: nothing outside it is deleted", () => {
    const destinations = [
      "File('clickhouse-2026-12-04T0215Z-v18.3.0/')",
      "File('nightly/clickhouse-31')",
      "File('../etc/')",
      "File('/var/lib/clickhouse/')",
      "File('a/../../b/')",
      "File('a//b')",
      "File('./a')",
      "File('')",
      "Disk('backups', 'clickhouse-31')",
      "S3('https://my-bucket.s3.amazonaws.com/x', 'k', 's')",
    ];
    const run = withClickhouseLibrary(
      'while IFS= read -r destination; do backup_clickhouse_file_folder "$destination" || echo none; done <<< "$DESTINATIONS"',
      { DESTINATIONS: destinations.join("\n") },
    );

    expect(run.stdout.split("\n")).toEqual([
      "/var/lib/clickhouse/backups/clickhouse-2026-12-04T0215Z-v18.3.0",
      "/var/lib/clickhouse/backups/nightly/clickhouse-31",
      "none",
      "none",
      "none",
      "none",
      "none",
      "none",
      "none",
      "none",
      "",
    ]);
  });

  test("what ClickHouse answers is shown with the destination's secrets hidden, and without the statement it repeats", () => {
    const run = withClickhouseLibrary(
      [
        'backup_clickhouse_secrets_of "$S3"',
        'backup_clickhouse_secrets_of "$SIGNED"',
        'backup_clickhouse_secrets_of "$FILE"',
        'printf "%s\\n" "$ANSWER" | backup_clickhouse_masked "$S3"',
        'backup_clickhouse_shown "$S3"',
        'backup_clickhouse_shown "$FILE"',
        'backup_clickhouse_resolve "$TEMPLATE" 2026-12-04T0215Z-v18.3.0 04 20261204T021501Z',
      ].join("\n"),
      {
        S3: "S3('https://my-bucket.s3.amazonaws.com/x', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY')",
        SIGNED:
          "S3('https://my-bucket.s3.amazonaws.com/x?X-Amz-Signature=abc123')",
        FILE: "File('clickhouse-31/')",
        ANSWER: [
          "Received exception from server (version 26.7.38):",
          "Code: 499. DB::Exception: Access Denied for AKIA_TEST_KEY. (S3_ERROR)",
          "(query: BACKUP DATABASE `oneuptime` TO S3('https://my-bucket.s3.amazonaws.com/x', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY') ASYNC)",
        ].join("\n"),
        TEMPLATE:
          "S3('https://my-bucket/clickhouse-{BACKUP}/{DAY}/{TIMESTAMP}', 'k', 's')",
      },
    );

    expect(run.status).toBe(0);
    expect(run.stdout.split("\n")).toEqual([
      "AKIA_TEST_KEY",
      "SUPER_SECRET_S3_KEY",
      "https://my-bucket.s3.amazonaws.com/x?X-Amz-Signature=abc123",
      "Received exception from server (version 26.7.38):",
      "Code: 499. DB::Exception: Access Denied for [HIDDEN]. (S3_ERROR)",
      "S3(...)",
      "File('clickhouse-31/')",
      "S3('https://my-bucket/clickhouse-2026-12-04T0215Z-v18.3.0/04/20261204T021501Z', 'k', 's')",
      "",
    ]);
  });

  test("--clickhouse-native-restore restores the backup its record names beside ClickHouse's database, keeps the tables that hold rows, and switches before npm run migrate", () => {
    const run = nativeRestore();

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "ClickHouse answers, and restores from File('clickhouse-31/').",
    );
    expect(run.stdout).toMatch(
      /- ClickHouse's tables are restored from its native backup, File\('clickhouse-31\/'\), into a new ClickHouse database, oneuptime_restore_\d{14}, each table that holds rows once\./,
    );
    expect(changesTo(run)).toEqual([
      `RESTORE DATABASE \`oneuptime\` AS \`oneuptime_restore_<t>\` ${VAULTS_LEFT_OUT} FROM File('clickhouse-31/') ASYNC`,
      "DROP TABLE IF EXISTS `oneuptime_restore_<t>`.`LogCountBaseline_mv` SYNC",
      "DROP TABLE IF EXISTS `oneuptime_restore_<t>`.`LogCountBaseline` SYNC",
      "DROP TABLE IF EXISTS `oneuptime_restore_<t>`.`LogItemV3` SYNC",
      "DROP TABLE IF EXISTS `oneuptime`.`LogCountBaseline_mv` SYNC",
      "RENAME DATABASE `oneuptime` TO `oneuptime_old_<t>`",
      "RENAME DATABASE `oneuptime_restore_<t>` TO `oneuptime`",
    ]);
    // In ClickHouse's volume before it asks, and followed until restored.
    expect(run.calls).toContain(
      "docker compose exec -T clickhouse test -f /var/lib/clickhouse/backups/clickhouse-31/.backup -o -f /var/lib/clickhouse/backups/clickhouse-31",
    );
    expect(run.clickhouseStatements).toContain(
      "SELECT status, error FROM system.backups WHERE id = '9e8f7a6b-1c2d-4e3f-8a4b-5c6d7e8f9a0b' FORMAT TSVRaw",
    );
    expect(run.stdout).toMatch(
      /Restored File\('clickhouse-31\/'\) into oneuptime_restore_\d{14}: each table that holds rows, once\./,
    );

    const switched = run.calls.findIndex((call) => {
      return /RENAME DATABASE `oneuptime_restore_\d{14}` TO `oneuptime`/.test(
        call,
      );
    });
    expect(switched).toBeGreaterThan(-1);
    expect(switched).toBeLessThan(
      run.calls.findIndex((call) => {
        return call.endsWith(" app migrate");
      }),
    );
    expect(run.stdout).toMatch(
      /ClickHouse's oneuptime holds the native backup File\('clickhouse-31\/'\)\. Its database from before the restore is kept as oneuptime_old_\d{14}, without its materialized views\./,
    );
  });

  test("--with-clickhouse restores the native backup when the backup has no export, only its record", () => {
    const run = nativeRestore({ args: ["--with-clickhouse"] });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "The backup has no ClickHouse export, but a native ClickHouse backup was made with it: that is the one restored.",
    );
    expect(changesTo(run)[0]).toBe(
      `RESTORE DATABASE \`oneuptime\` AS \`oneuptime_restore_<t>\` ${VAULTS_LEFT_OUT} FROM File('clickhouse-31/') ASYNC`,
    );
  });

  test("the destination given, or CLICKHOUSE_BACKUP_DESTINATION for a backup made before the record, with the placeholders filled in", () => {
    const given = nativeRestore({
      args: ["--clickhouse-native-restore=File('copies/clickhouse-{BACKUP}/')"],
      files: {
        "Backups/clickhouse-31/native-backup.txt": RECORD.replace(
          "database=oneuptime",
          "database=telemetry",
        ),
      },
    });
    const before = nativeRestore({
      files: {},
      extraConfig: ["CLICKHOUSE_BACKUP_DESTINATION=File('ch-{DAY}/')"],
    });

    expect(given.status).toBe(0);
    // The database it holds is the one the record names.
    expect(changesTo(given)[0]).toBe(
      `RESTORE DATABASE \`telemetry\` AS \`oneuptime_restore_<t>\` ${VAULTS_LEFT_OUT} FROM File('copies/clickhouse-31/') ASYNC`,
    );
    expect(given.calls).toContain(
      "docker compose exec -T clickhouse test -f /var/lib/clickhouse/backups/copies/clickhouse-31/.backup -o -f /var/lib/clickhouse/backups/copies/clickhouse-31",
    );
    expect(before.status).toBe(0);
    expect(changesTo(before)[0]).toBe(
      `RESTORE DATABASE \`oneuptime\` AS \`oneuptime_restore_<t>\` ${VAULTS_LEFT_OUT} FROM File('ch-31/') ASYNC`,
    );
  });

  // #19291: ClickHouse writes a File backup whose name ends like an archive as one file.
  test("a File backup that is one archive file is found and restored", () => {
    const run = nativeRestore({
      args: ["--clickhouse-native-restore=File('clickhouse-{BACKUP}.zip')"],
      env: { STUB_CH_FILE_BACKUP: "archive" },
    });

    expect(run.stderr).not.toContain("There is no native ClickHouse backup");
    expect(run.status).toBe(0);
    expect(run.calls).toContain(
      "docker compose exec -T clickhouse test -f /var/lib/clickhouse/backups/clickhouse-31.zip/.backup -o -f /var/lib/clickhouse/backups/clickhouse-31.zip",
    );
    expect(changesTo(run)[0]).toBe(
      `RESTORE DATABASE \`oneuptime\` AS \`oneuptime_restore_<t>\` ${VAULTS_LEFT_OUT} FROM File('clickhouse-31.zip') ASYNC`,
    );
  });

  test("an S3 backup is restored from CLICKHOUSE_BACKUP_DESTINATION with the values its record kept, its keys on no command line and in nothing it says", () => {
    const files = {
      "Backups/clickhouse-31/native-backup.txt": [
        "database=oneuptime",
        "engine=S3",
        "backup=2026-12-31T0215Z-v18.3.0",
        "day=31",
        "timestamp=20261231T021500Z",
        "",
      ].join("\n"),
    };
    const extraConfig = [
      "CLICKHOUSE_PASSWORD=ch-secret",
      "CLICKHOUSE_BACKUP_DESTINATION=S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}-{TIMESTAMP}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY')",
    ];
    const restored = nativeRestore({ files, extraConfig });
    const failed = nativeRestore({
      files,
      extraConfig,
      env: {
        STUB_CH_NATIVE: "async-fail",
        STUB_CH_BACKUP_ERROR:
          "Code: 499. DB::Exception: Access Denied for AKIA_TEST_KEY. (S3_ERROR)",
      },
    });

    expect(restored.status).toBe(0);
    expect(changesTo(restored)[0]).toBe(
      `RESTORE DATABASE \`oneuptime\` AS \`oneuptime_restore_<t>\` ${VAULTS_LEFT_OUT} FROM S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-2026-12-31T0215Z-v18.3.0-20261231T021500Z', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY') ASYNC`,
    );
    expect(restored.stdout).toContain(
      "ClickHouse answers, and restores from S3(...).",
    );
    expect(restored.calls.join("\n")).not.toContain(" test -f ");

    expect(failed.status).toBe(1);
    expect(failed.stdout).toContain(
      "Code: 499. DB::Exception: Access Denied for [HIDDEN]. (S3_ERROR) (RESTORE_FAILED)",
    );
    expect(failed.stderr).toMatch(
      /Restore failed at: Restoring ClickHouse into a new database, oneuptime_restore_\d{14}\./,
    );
    expect(failed.stderr).toContain(
      "ClickHouse did not restore its native backup S3(...): its error is above.",
    );
    expect(failed.stderr).toMatch(
      /The new ClickHouse database oneuptime_restore_\d{14} was dropped\. ClickHouse's oneuptime was not changed\./,
    );
    expect(changesTo(failed).slice(-1)[0]).toBe(
      "DROP DATABASE IF EXISTS `oneuptime_restore_<t>` SYNC",
    );
    expect(
      changesTo(failed).filter((change) => {
        return change.startsWith("RENAME");
      }),
    ).toEqual([]);

    for (const run of [restored, failed]) {
      expectNoSecretShown(run);
    }
  });

  test("it is checked before it asks: a File backup ClickHouse's volume does not hold, a {TIMESTAMP} nothing recorded, no destination, or Null - nothing changes", () => {
    const missing = nativeRestore({ env: { STUB_CH_FILE_BACKUP: "missing" } });
    const untimed = nativeRestore({
      files: {},
      extraConfig: [
        "CLICKHOUSE_BACKUP_DESTINATION=S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{TIMESTAMP}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY')",
      ],
    });
    const nowhere = nativeRestore({ files: {} });
    const nothing = nativeRestore({
      args: ["--clickhouse-native-restore=Null"],
    });

    expect(missing.stderr).toContain(
      "There is no native ClickHouse backup at File('clickhouse-31/'): ClickHouse's /var/lib/clickhouse/backups/clickhouse-31 holds none.",
    );
    expect(untimed.stderr).toContain(
      "The destination holds {TIMESTAMP}, the time the native ClickHouse backup was made, which nothing beside db-31.backup records.",
    );
    expect(nowhere.stderr).toContain(
      "Nothing says where the native ClickHouse backup of db-31.backup is: set CLICKHOUSE_BACKUP_DESTINATION in config.env as it was when the backup was made",
    );
    expect(nothing.stderr).toContain(
      "Null is no ClickHouse backup to restore from",
    );
    for (const run of [missing, untimed, nowhere, nothing]) {
      expect(run.status).toBe(1);
      expect(run.stderr).toContain("Restore failed at: Checking ClickHouse.");
      expect(run.stderr).toContain("ClickHouse's oneuptime was not changed.");
      expect(run.stdout).not.toContain("Do you want to restore");
      expect(changesMade(run)).toEqual([]);
      expect(changesTo(run)).toEqual([]);
    }
    expectNoSecretShown(untimed);
  });
});

/*
 * #12903: backup.sh named a dump after the day of the month, so 31 files of
 * all ages were kept by accident, nothing checked for room before writing a
 * dump as large as the database onto the disk it lives on, and restore.sh's
 * default, db-31.backup, could be two months old. Dumps are named for when
 * they were made and by which OneUptime, BACKUP_KEEP_DAYS days of them are
 * kept, a run with no room is refused, and restore.sh restores the newest
 * unless told which, and says how old it is.
 */

/** Runs `script` in bash, Scripts/Install/BackupDumps.sh sourced, with `env`. */
function withDumpsLibrary(script, env) {
  const result = spawnSync(
    "bash",
    [
      "--norc",
      "-c",
      `set -euo pipefail\n. ${JSON.stringify(DUMPS_LIBRARY_PATH)}\n${script}`,
    ],
    { encoding: "utf8", env: Object.assign({}, process.env, env || {}) },
  );

  return {
    status: result.status,
    stdout: result.stdout || "",
    stderr: result.stderr || "",
  };
}

/** The ClickHouse export backup.sh --with-clickhouse writes beside a dump. */
function exportOf(name) {
  return `clickhouse-${name.slice("db-".length, -".backup".length)}`;
}

describe("Scripts/Install/BackupDumps.sh (#12903)", () => {
  test("with BACKUP_KEEP_DAYS=7 and a backup a day, the folder holds 7 dumps after 10 days", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-keep-"));

    try {
      const run = withDumpsLibrary(
        [
          "for day in 01 02 03 04 05 06 07 08 09 10; do",
          '  name="$(backup_dump_name "2026-11-${day}T0215" 18.3.0)"',
          '  printf PGDMP > "$FOLDER/$name"',
          '  mkdir -p "$FOLDER/$(backup_dump_clickhouse_folder "$name")"',
          '  backup_dumps_prune "$FOLDER" 7 "$name"',
          "done",
        ].join("\n"),
        { FOLDER: folder },
      );
      const left = fs.readdirSync(folder).sort();
      const days = ["04", "05", "06", "07", "08", "09", "10"];

      expect(run.status).toBe(0);
      expect(
        left.filter((name) => {
          return name.endsWith(".backup");
        }),
      ).toEqual(
        days.map((day) => {
          return `db-2026-11-${day}T0215Z-v18.3.0.backup`;
        }),
      );
      // Each with its ClickHouse export; the deleted ones' went with them.
      expect(
        left.filter((name) => {
          return name.startsWith("clickhouse-");
        }),
      ).toEqual(
        days.map((day) => {
          return `clickhouse-2026-11-${day}T0215Z-v18.3.0`;
        }),
      );
      expect(run.stdout).toContain(
        "Deleted db-2026-11-03T0215Z-v18.3.0.backup: from more than BACKUP_KEEP_DAYS (7) days before this backup.",
      );
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });

  test("names, versions and ages read from a dump's name; one from before is dated by its file", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-names-"));

    try {
      fs.writeFileSync(path.join(folder, "db-17.backup"), "PGDMP");
      fs.utimesSync(
        path.join(folder, "db-17.backup"),
        new Date("2026-11-17T02:15:00Z"),
        new Date("2026-11-17T02:15:00Z"),
      );
      const run = withDumpsLibrary(
        [
          "backup_dump_name 2026-12-04T0215 18.3.0",
          'backup_dump_name 2026-12-04T0215 ""',
          "backup_dump_name 2026-12-04T0215 18.3.0 before-restore",
          "backup_dump_version_of db-2026-12-04T0215Z-v18.3.0.backup",
          'echo "[$(backup_dump_version_of db-2026-12-04T0215Z-vunknown.backup)]"',
          'echo "[$(backup_dump_version_of db-17.backup)]"',
          'backup_dump_made_at "$FOLDER" db-2026-12-04T0215Z-v18.3.0.backup',
          'backup_dump_made_at "$FOLDER" db-17.backup',
          "backup_dump_day_of_month db-2026-12-04T0215Z-v18.3.0.backup",
          "backup_dump_day_of_month db-17.backup",
          "backup_dump_clickhouse_folder db-17.backup",
          "backup_dump_human_size 52428800",
          "backup_dump_human_age 1500",
          "backup_dump_human_age 4320",
          'if backup_dump_is_named_by_backup db-manual.backup; then echo named; else echo "not named"; fi',
          'if backup_dump_is_named_by_backup before-restore-2026-12-04T0215Z-v18.3.0.backup; then echo named; else echo "not named"; fi',
        ].join("\n"),
        { FOLDER: folder },
      );

      expect(run.stderr).toBe("");
      expect(run.stdout.split("\n")).toEqual([
        "db-2026-12-04T0215Z-v18.3.0.backup",
        "db-2026-12-04T0215Z-vunknown.backup",
        "before-restore-2026-12-04T0215Z-v18.3.0.backup",
        "18.3.0",
        "[]",
        "[]",
        "2026-12-04T0215",
        "2026-11-17T0215",
        "04",
        "17",
        "clickhouse-17",
        "50.0 MB",
        "25 hours old",
        "3 days old",
        "not named",
        "not named",
        "",
      ]);
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });

  test("a newer version is one with a higher release number, read as the Enterprise restore reads them", () => {
    const run = withDumpsLibrary(
      [
        "for pair in '18.4.0 18.3.0' '18.10.0 18.9.0' '18.3.1-rc.1 18.3.0' '18.3.0 18.3.0' '18.2.9 18.3.0' 'unknown 18.3.0' '18.3.0 unknown' '19 18.0'; do",
        "  set -- $pair",
        '  if backup_dump_version_is_newer "$1" "$2"; then echo "$1 newer"; else echo "$1 not newer"; fi',
        "done",
      ].join("\n"),
    );

    expect(run.stdout.trim().split("\n")).toEqual([
      "18.4.0 newer",
      "18.10.0 newer",
      "18.3.1-rc.1 newer",
      "18.3.0 not newer",
      "18.2.9 not newer",
      "unknown not newer",
      "18.3.0 not newer",
      "19 not newer",
    ]);
  });
});

describe("backup.sh keeps BACKUP_KEEP_DAYS days of dumps (#12903)", () => {
  // A dump a day for the 9 days before today, each with its ClickHouse export.
  const earlier = [1, 2, 3, 4, 5, 6, 7, 8, 9].map((days) => {
    return dumpName(daysAgo(days), "18.2.0");
  });
  const earlierFiles = Object.fromEntries(
    earlier.flatMap((name) => {
      return [
        [`Backups/${name}`, "PGDMP"],
        [`Backups/${exportOf(name)}/LogItem.ddl`, "CREATE TABLE LogItem"],
      ];
    }),
  );

  /** The earlier dumps a run that wrote `written` keeps with `keepDays`. */
  function keptOf(written, keepDays) {
    return earlier.filter((name) => {
      return dayOfDump(name) > dayOfDump(written) - keepDays;
    });
  }

  test("a good run deletes the dumps made more than BACKUP_KEEP_DAYS days before it, with their ClickHouse exports", () => {
    const run = runScript(BACKUP_PATH, {
      files: earlierFiles,
      extraConfig: ["BACKUP_KEEP_DAYS=7"],
    });
    const written = path.posix.basename(run.nodeArguments[2]);
    const kept = keptOf(written, 7);

    expect(run.status).toBe(0);
    expect(kept.length).toBeGreaterThanOrEqual(5);
    expect(
      run.backups.filter((name) => {
        return name.endsWith(".backup");
      }),
    ).toEqual([...kept, written].sort());
    expect(
      run.backups.filter((name) => {
        return name.startsWith("clickhouse-");
      }),
    ).toEqual(kept.map(exportOf).sort());
    for (const name of earlier.filter((dump) => {
      return !kept.includes(dump);
    })) {
      expect(run.stdout).toContain(
        `Deleted ${name}: from more than BACKUP_KEEP_DAYS (7) days before this backup.`,
      );
    }
  });

  test("keeps 14 days when BACKUP_KEEP_DAYS is not set", () => {
    const fortnight = [13, 14, 15].map((days) => {
      return dumpName(daysAgo(days), "18.1.0");
    });
    const run = runScript(BACKUP_PATH, {
      files: Object.fromEntries(
        fortnight.map((name) => {
          return [`Backups/${name}`, "PGDMP"];
        }),
      ),
    });
    const written = path.posix.basename(run.nodeArguments[2]);

    expect(run.status).toBe(0);
    expect(run.backups).toEqual(
      [
        ...fortnight.filter((name) => {
          return dayOfDump(name) > dayOfDump(written) - 14;
        }),
        written,
      ].sort(),
    );
  });

  test("dumps named as before go by when they were written; what backup.sh did not name stays", () => {
    const safety = `before-restore-${dumpName(daysAgo(30), "18.0.0").slice("db-".length)}`;
    const run = runScript(BACKUP_PATH, {
      files: {
        "Backups/db-17.backup": { content: "PGDMP", mtime: daysAgo(20) },
        "Backups/clickhouse-17/LogItem.ddl": "CREATE TABLE LogItem",
        "Backups/db-18.backup": { content: "PGDMP", mtime: daysAgo(2) },
        "Backups/db-manual.backup": { content: "PGDMP", mtime: daysAgo(40) },
        [`Backups/${safety}`]: { content: "PGDMP", mtime: daysAgo(30) },
        "Backups/notes.txt": { content: "mine", mtime: daysAgo(40) },
      },
      extraConfig: ["BACKUP_KEEP_DAYS=7"],
    });
    const written = path.posix.basename(run.nodeArguments[2]);

    expect(run.status).toBe(0);
    expect(run.backups).toEqual(
      ["db-18.backup", "db-manual.backup", safety, "notes.txt", written].sort(),
    );
  });

  test("a run that failed deletes nothing, so failing backups never delete the last good one", () => {
    const run = runScript(BACKUP_PATH, {
      files: earlierFiles,
      extraConfig: ["BACKUP_KEEP_DAYS=1"],
      env: { STUB_DUMP: "fail" },
    });

    expect(run.status).toBe(1);
    expect(
      run.backups.filter((name) => {
        return name.endsWith(".backup");
      }),
    ).toEqual([...earlier].sort());
  });

  test("BACKUP_KEEP_DAYS=0 keeps every dump, and one that is not a number deletes none and says so", () => {
    const all = runScript(BACKUP_PATH, {
      files: earlierFiles,
      extraConfig: ["BACKUP_KEEP_DAYS=0"],
    });
    const typo = runScript(BACKUP_PATH, {
      files: earlierFiles,
      extraConfig: ["BACKUP_KEEP_DAYS=2w"],
    });

    for (const run of [all, typo]) {
      expect(run.status).toBe(0);
      expect(
        run.backups.filter((name) => {
          return name.endsWith(".backup");
        }),
      ).toHaveLength(earlier.length + 1);
    }
    expect(typo.stdout).toContain(
      'No backup was deleted: BACKUP_KEEP_DAYS is "2w" in config.env, not a number of days',
    );
  });
});

describe("backup.sh checks for room first (#12903)", () => {
  const lastDump = dumpName(daysAgo(1), "18.3.0");
  // 10 KB: the next one needs 12 KB free, its size and a fifth more.
  const files = { [`Backups/${lastDump}`]: "x".repeat(10240) };

  test("refuses a run the folder has no room for, says why, and reports it failed", () => {
    const run = runScript(BACKUP_PATH, {
      files: files,
      env: { STUB_DF_AVAILABLE_KB: "11" },
    });

    expect(run.status).toBe(1);
    expect(run.databaseCommand).not.toMatch(/pg_dump/);
    expect(run.stdout).toContain("Backup refused: ");
    expect(run.stdout).toContain(
      `has 11.0 KB free, and the last dump, ${lastDump}, is 10.0 KB, so the next one needs about 12.0 KB`,
    );
    expect(run.stdout).not.toContain("Backup completed successfully");
    expect(run.nodeArguments[1]).toBe("1");
    expect(run.backups).toEqual([lastDump]);
  });

  test("runs when the last dump's size and a fifth more is free", () => {
    const run = runScript(BACKUP_PATH, {
      files: files,
      env: { STUB_DF_AVAILABLE_KB: "12" },
    });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(/pg_dump\b/);
  });

  test("the first backup, with no dump before it to go by, is not held up", () => {
    const run = runScript(BACKUP_PATH, { env: { STUB_DF_AVAILABLE_KB: "1" } });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(/pg_dump\b/);
  });
});

/*
 * #12897: npm start schedules `bash <folder>/backup.sh --scheduled`, which
 * cron or systemd start in $HOME or /, with no environment but PATH. The
 * script runs from its own folder; a scheduled run writes what it said to
 * Backups/backup.log, leaves 2 GB free on the disk besides its dump (a tenth
 * of a smaller disk), goes by the database's size before its first dump,
 * and tells OneUptime a refused run failed for lack of disk space.
 */
describe("backup.sh runs every night with nobody watching (#12897)", () => {
  const lastDump = dumpName(daysAgo(1), "18.3.0");
  const tenKilobytes = { [`Backups/${lastDump}`]: "x".repeat(10240) };
  const GB_IN_KB = 1024 * 1024;

  test("started from /, by its absolute path, with nothing but PATH, it reads its own config.env and writes into its own Backups", () => {
    const run = runScript(BACKUP_PATH, { from: "/", onlyPath: true });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain("Backup completed successfully");
    expect(run.pgPassword).toBe("notarealpassword");
    expect(
      run.backups.filter((file) => {
        return DATED_DUMP_NAME.test(file);
      }),
    ).toHaveLength(1);
  });

  test("--scheduled writes what it says to Backups/backup.log, after the time it started, and says nothing", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      from: "/",
      onlyPath: true,
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toBe("");
    expect(run.backupLog).toMatch(
      /^\n\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z The backup npm start scheduled \(BACKUP_SCHEDULE in config\.env\):\nStarting backup\.\.\.\./,
    );
    expect(run.backupLog).toContain("Backup completed successfully");
    expect(run.nodeArguments[1]).toBe("0");
  });

  test("the log is added to, and starts again as backup.log.1 past a megabyte", () => {
    const kept = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      files: { "Backups/backup.log": "the night before\n" },
    });

    expect(kept.backupLog.startsWith("the night before\n\n")).toBe(true);

    const rotated = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      files: { "Backups/backup.log": "x".repeat(1048577) },
    });

    expect(rotated.backups).toContain("backup.log.1");
    expect(rotated.backupLog.startsWith("\n")).toBe(true);
  });

  test("a log it cannot write never stops the run before it has told OneUptime", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      // A folder where the log goes: every write to it fails, as on a full disk.
      files: { "Backups/backup.log/kept": "" },
    });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toMatch(/pg_dump\b/);
    expect(run.nodeArguments[1]).toBe("0");
  });

  test("a scheduled run leaves 2 GB free on the disk besides its dump: refused, nothing written, and OneUptime told it failed for lack of disk space", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      files: tenKilobytes,
      env: { STUB_DF_AVAILABLE_KB: String(GB_IN_KB) },
    });

    expect(run.status).toBe(1);
    expect(run.databaseCommand).not.toMatch(/pg_dump\b/);
    expect(run.backupLog).toContain("Backup refused: ");
    expect(run.backupLog).toContain(
      `has 1.0 GB free, and the last dump, ${lastDump}, is 10.0 KB, so the next one needs about 12.0 KB: its size and a fifth more, and a scheduled backup leaves 2.0 GB free on the disk besides`,
    );
    expect(run.backups).toEqual(["backup.log", lastDump]);
    expect(run.nodeArguments.slice(1)).toEqual([
      "1",
      expect.stringMatching(/\/Backups\/db-.*\.backup$/),
      "--clickhouse=skipped",
      "--offsite=skipped",
      "--refused=no-room",
    ]);
  });

  test("the same room is enough for a run by hand, which keeps no more than its dump needs", () => {
    const run = runScript(BACKUP_PATH, {
      files: tenKilobytes,
      env: { STUB_DF_AVAILABLE_KB: String(GB_IN_KB) },
    });

    expect(run.status).toBe(0);
    expect(run.nodeArguments).not.toContain("--refused=no-room");
  });

  test("on a disk smaller than 20 GB, a tenth of it is kept free", () => {
    const smallDisk = { STUB_DF_TOTAL_KB: String(10 * GB_IN_KB) };
    const enough = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      files: tenKilobytes,
      env: Object.assign(
        { STUB_DF_AVAILABLE_KB: String(GB_IN_KB + 12) },
        smallDisk,
      ),
    });
    const short = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      files: tenKilobytes,
      env: Object.assign({ STUB_DF_AVAILABLE_KB: String(GB_IN_KB) }, smallDisk),
    });

    expect(enough.status).toBe(0);
    expect(short.status).toBe(1);
    expect(short.backupLog).toContain(
      "and a scheduled backup leaves 1.0 GB free on the disk besides",
    );
  });

  test("before its first dump, a scheduled run goes by the database's size", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      env: {
        STUB_DF_AVAILABLE_KB: String(6 * GB_IN_KB),
        STUB_PG_DATABASE_SIZE: String(5 * 1024 * 1024 * 1024),
      },
    });

    expect(run.status).toBe(1);
    expect(run.backupLog).toContain(
      "has 6.0 GB free, and the database is 5.0 GB, which its first dump could need, and a scheduled backup leaves 2.0 GB free on the disk besides",
    );
    expect(run.nodeArguments).toContain("--refused=no-room");

    const roomy = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      env: {
        STUB_DF_AVAILABLE_KB: String(8 * GB_IN_KB),
        STUB_PG_DATABASE_SIZE: String(5 * 1024 * 1024 * 1024),
      },
    });

    expect(roomy.status).toBe(0);
  });

  test("a scheduled run asks PostgreSQL first, as the night a server was off is backed up when it boots; a run by hand does not", () => {
    const asksFirst = (run) => {
      const asked = run.calls.findIndex((call) => {
        return call.includes("--command=SELECT 1");
      });
      const dumped = run.calls.findIndex((call) => {
        return /\/usr\/bin\/pg_dump /.test(call);
      });

      return asked !== -1 && asked < dumped;
    };

    expect(asksFirst(runScript(BACKUP_PATH, { args: ["--scheduled"] }))).toBe(
      true,
    );
    expect(asksFirst(runScript(BACKUP_PATH))).toBe(false);
  });

  test("a failed dump is not a refusal: OneUptime is told it failed, not why", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--scheduled"],
      env: { STUB_DUMP: "fail" },
    });

    expect(run.status).toBe(1);
    expect(run.nodeArguments).not.toContain("--refused=no-room");
  });

  const flock = spawnSync("bash", ["--norc", "-c", "command -v flock"], {
    encoding: "utf8",
  }).stdout.trim();

  (flock ? test : test.skip)(
    "one backup at a time: a run while another holds the script is not started",
    () => {
      const run = runScript(BACKUP_PATH, {
        wrap: [flock, "-n", "backup.sh"],
      });

      expect(run.status).toBe(1);
      expect(run.stdout).toContain(
        "Backup not started: another backup of this OneUptime is running.",
      );
      expect(run.databaseCommand).not.toMatch(/pg_dump\b/);
      expect(run.nodeArguments).toEqual([]);
    },
  );
});

/*
 * #12899: with BACKUP_OFFSITE_DESTINATION set, each good dump is copied off
 * the server - to S3 or storage that speaks S3, over SFTP, or to a mounted
 * folder - by rclone, in a container of its pinned image; the copy's size is
 * checked against the dump's, and the copies there made more than
 * BACKUP_KEEP_DAYS days before it are deleted, never the newest. A copy that
 * fails leaves the backup as it is, ends the run with an error, and is
 * reported apart from the backup, which succeeded. No key is ever on a
 * command line, or in what the run prints.
 */
describe("backup.sh copies each backup off the server (#12899)", () => {
  const S3 = [
    "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime",
    "BACKUP_OFFSITE_ACCESS_KEY_ID=AKIAOFFSITEEXAMPLE",
    "BACKUP_OFFSITE_SECRET_ACCESS_KEY=offsite/secret+key",
    "BACKUP_OFFSITE_REGION=eu-west-1",
  ];
  const KEYS = ["AKIAOFFSITEEXAMPLE", "offsite/secret+key"];
  const hasOpenssl =
    spawnSync("bash", ["--norc", "-c", "command -v openssl"], {
      encoding: "utf8",
    }).stdout.trim() !== "";

  // The dump the run made.
  const dumpOf = (run) => {
    return run.backups.find((name) => {
      return DATED_DUMP_NAME.test(name);
    });
  };

  // The files there, in `folder`, by name.
  const copiedTo = (run, folder) => {
    return Object.keys(run.remote)
      .filter((file) => {
        return file.startsWith(`${folder}/`);
      })
      .map((file) => {
        return file.slice(folder.length + 1);
      })
      .sort();
  };

  // Every run of rclone's container.
  const rcloneCalls = (run) => {
    return run.calls.filter((call) => {
      return call.includes(" rclone/rclone:");
    });
  };

  // What the run printed, and every argument docker was given.
  const shown = (run) => {
    return `${run.stdout}\n${run.stderr}\n${run.backupLog || ""}`;
  };

  test("with BACKUP_OFFSITE_DESTINATION empty, nothing is copied, and the run is as it was", () => {
    const run = runScript(BACKUP_PATH);

    expect(run.status).toBe(0);
    expect(rcloneCalls(run)).toEqual([]);
    expect(run.stdout).not.toContain("off this server");
    expect(run.stdout).toContain("Reminder: back up config.env");
    expect(run.remote).toEqual({});
    expect(run.nodeArguments.slice(3)).toEqual([
      "--clickhouse=skipped",
      "--offsite=skipped",
    ]);
  });

  test("a bucket: the dump is there at its size, the run ends well, and OneUptime is told it was copied", () => {
    const run = runScript(BACKUP_PATH, { extraConfig: S3 });
    const dump = dumpOf(run);

    expect(run.status).toBe(0);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual([dump]);
    expect(run.remote[`my-bucket/oneuptime/${dump}`].toString()).toBe("PGDMP");
    expect(run.backups).toContain(dump);
    expect(run.stdout).toContain(
      `Copying ${dump} off this server, to s3://my-bucket/oneuptime....`,
    );
    expect(run.stdout).toContain(
      `Copied off this server: s3://my-bucket/oneuptime/${dump}, 5 bytes, the backup's size.`,
    );
    expect(run.nodeArguments.slice(1)).toEqual([
      "0",
      expect.stringMatching(/\/Backups\/db-.*\.backup$/),
      "--clickhouse=skipped",
      "--offsite=ok",
    ]);
  });

  test("rclone runs in its pinned image, given its keys in its environment by name, never on a command line or in what the run prints", () => {
    const run = runScript(BACKUP_PATH, { extraConfig: S3 });
    const image =
      /^BACKUP_OFFSITE_IMAGE="(rclone\/rclone:\d+\.\d+\.\d+)"$/m.exec(
        read(OFFSITE_LIBRARY_PATH),
      );

    expect(image).not.toBeNull();
    expect(rcloneCalls(run).length).toBeGreaterThan(0);

    for (const call of rcloneCalls(run)) {
      expect(call).toContain(` ${image[1]} --config=/dev/null `);
      expect(call).toContain(" -e RCLONE_CONFIG_OFFSITE_SECRET_ACCESS_KEY ");
    }

    for (const key of KEYS) {
      expect(run.databaseArguments.join("\n")).not.toContain(key);
      expect(shown(run)).not.toContain(key);
    }

    expect(run.rcloneEnvironment.split("\n")).toEqual(
      expect.arrayContaining([
        "RCLONE_CONFIG_OFFSITE_TYPE=s3",
        "RCLONE_CONFIG_OFFSITE_PROVIDER=AWS",
        "RCLONE_CONFIG_OFFSITE_REGION=eu-west-1",
        "RCLONE_CONFIG_OFFSITE_ACCESS_KEY_ID=AKIAOFFSITEEXAMPLE",
        "RCLONE_CONFIG_OFFSITE_SECRET_ACCESS_KEY=offsite/secret+key",
        "RCLONE_CONFIG_OFFSITE_NO_CHECK_BUCKET=true",
      ]),
    );
    expect(run.rcloneEnvironment).not.toContain("ENV_AUTH");
  });

  test("with neither key, the server's instance role, which rclone reaches on the host's network", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: ["BACKUP_OFFSITE_DESTINATION=s3://my-bucket"],
    });

    expect(run.status).toBe(0);
    expect(copiedTo(run, "my-bucket")).toEqual([dumpOf(run)]);
    expect(run.rcloneEnvironment).toContain(
      "RCLONE_CONFIG_OFFSITE_ENV_AUTH=true",
    );
    expect(run.rcloneEnvironment).not.toContain("ACCESS_KEY_ID");

    for (const call of rcloneCalls(run)) {
      expect(call).toMatch(/^docker run --rm --net=host /);
    }
  });

  test("storage that speaks S3, at BACKUP_OFFSITE_ENDPOINT", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3.concat([
        "BACKUP_OFFSITE_ENDPOINT=https://account.r2.cloudflarestorage.com",
      ]),
    });

    expect(run.status).toBe(0);
    expect(run.rcloneEnvironment.split("\n")).toEqual(
      expect.arrayContaining([
        "RCLONE_CONFIG_OFFSITE_PROVIDER=Other",
        "RCLONE_CONFIG_OFFSITE_ENDPOINT=https://account.r2.cloudflarestorage.com",
      ]),
    );
  });

  test("one key without the other is refused, and the copy reported as failed", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: [
        "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime",
        "BACKUP_OFFSITE_ACCESS_KEY_ID=AKIAOFFSITEEXAMPLE",
      ],
    });

    expect(run.status).toBe(1);
    expect(rcloneCalls(run)).toEqual([]);
    expect(run.stdout).toContain(
      "BACKUP_OFFSITE_ACCESS_KEY_ID and BACKUP_OFFSITE_SECRET_ACCESS_KEY go together: set both, or neither to sign in as the server's instance role.",
    );
    expect(run.nodeArguments[1]).toBe("0");
    expect(run.nodeArguments).toContain("--offsite=failed");
  });

  test("an upload that fails: the backup is kept and reported as made, the copy as failed, the run ends with an error, and rclone's words are shown without the keys", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      env: { STUB_RCLONE_FAIL: "copyto" },
    });
    const dump = dumpOf(run);

    expect(run.status).toBe(1);
    expect(run.backups).toContain(dump);
    expect(run.stdout).toContain("Backup completed successfully:");
    expect(run.stderr).toContain(
      "ERROR : copyto failed: AccessDenied for [hidden] and [hidden]",
    );
    expect(run.stdout).toContain(
      "Copying the backup off this server failed: rclone could not write it to s3://my-bucket/oneuptime (what it said is above). The backup is still in ",
    );

    for (const key of KEYS) {
      expect(shown(run)).not.toContain(key);
    }

    expect(run.remote).toEqual({});
    expect(run.nodeArguments.slice(1)).toEqual([
      "0",
      expect.stringMatching(/\/Backups\/db-.*\.backup$/),
      "--clickhouse=skipped",
      "--offsite=failed",
    ]);
  });

  test("a copy that is not the dump's size is a copy that failed", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      env: { STUB_RCLONE_SHORT: "true" },
    });
    const dump = dumpOf(run);

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      `Copying the backup off this server failed: s3://my-bucket/oneuptime/${dump} is 2 bytes, and the backup 5.`,
    );
    expect(run.nodeArguments).toContain("--offsite=failed");
  });

  test("after a good copy, the copies there made more than BACKUP_KEEP_DAYS days before it are deleted; newer ones, the copy just made and files backup.sh did not name are kept", () => {
    const old = dumpName(daysAgo(20), "18.2.0");
    const oldConfig = old
      .replace(/^db-/, "config-")
      .replace(/\.backup$/, ".env.enc");
    const recent = dumpName(daysAgo(3), "18.2.0");
    // Dated after this run: a clock ahead of this one's.
    const later = dumpName(daysAgo(-2), "18.3.0");
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      remote: {
        [`my-bucket/oneuptime/${old}`]: "PGDMP",
        [`my-bucket/oneuptime/${oldConfig}`]: "Salted__",
        [`my-bucket/oneuptime/${recent}`]: "PGDMP",
        [`my-bucket/oneuptime/${later}`]: "PGDMP",
        // Named as backup.sh named dumps before #12903: no date to go by.
        "my-bucket/oneuptime/db-17.backup": "PGDMP",
        "my-bucket/oneuptime/notes.txt": "the operator's",
      },
    });
    const dump = dumpOf(run);

    expect(run.status).toBe(0);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
      [dump, recent, later, "db-17.backup", "notes.txt"].sort(),
    );
    expect(run.stdout).toContain(
      `Deleted s3://my-bucket/oneuptime/${old}: from more than BACKUP_KEEP_DAYS (14) days before this backup.`,
    );
    expect(run.stdout).toContain(
      `Deleted s3://my-bucket/oneuptime/${oldConfig}: from more than BACKUP_KEEP_DAYS (14) days before this backup.`,
    );
  });

  test("BACKUP_KEEP_DAYS=0 keeps every copy there, and a copy that failed deletes none", () => {
    const old = dumpName(daysAgo(400), "17.0.0");
    const remote = { [`my-bucket/oneuptime/${old}`]: "PGDMP" };
    const keepAll = runScript(BACKUP_PATH, {
      extraConfig: S3.concat(["BACKUP_KEEP_DAYS=0"]),
      remote: remote,
    });
    const failed = runScript(BACKUP_PATH, {
      extraConfig: S3,
      remote: remote,
      env: { STUB_RCLONE_FAIL: "copyto" },
    });

    expect(keepAll.status).toBe(0);
    expect(copiedTo(keepAll, "my-bucket/oneuptime")).toEqual(
      [old, dumpOf(keepAll)].sort(),
    );
    expect(failed.status).toBe(1);
    expect(copiedTo(failed, "my-bucket/oneuptime")).toEqual([old]);
  });

  // The ClickHouse folder of the dump <dump>: db-<stamp>.backup -> clickhouse-<stamp>.
  const clickhouseOf = (dump) => {
    return dump.replace(/^db-/, "clickhouse-").replace(/\.backup$/, "");
  };

  // The files of the ClickHouse folder <folder> of the run, by their names in it.
  const filesOf = (run, folder) => {
    return run.backupFiles
      .filter((file) => {
        return file.startsWith(`${folder}/`);
      })
      .map((file) => {
        return file.slice(folder.length + 1);
      })
      .sort();
  };

  // #13028: the export went nowhere, and the run said the backup was copied.
  test("the ClickHouse export goes with its dump, in a folder of the same name there, each file the size it is here, and OneUptime is told it was copied (#13028)", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      args: ["--with-clickhouse"],
    });
    const dump = dumpOf(run);
    const exportName = clickhouseOf(dump);
    const exported = filesOf(run, exportName);

    expect(run.status).toBe(0);
    expect(exported).toEqual([
      "LogCountBaselineLocal.ddl",
      "LogCountBaselineLocal.native",
      "LogItemV3Local.ddl",
      "LogItemV3Local.native",
    ]);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
      [dump]
        .concat(
          exported.map((file) => {
            return `${exportName}/${file}`;
          }),
        )
        .sort(),
    );

    for (const file of exported) {
      expect(run.remote[`my-bucket/oneuptime/${exportName}/${file}`]).toEqual(
        run.backupContents[`${exportName}/${file}`],
      );
    }

    expect(run.stdout).toContain(
      `Copying ${exportName}, ClickHouse's part of the backup, off this server, to s3://my-bucket/oneuptime....`,
    );
    expect(run.stdout).toMatch(
      new RegExp(
        `Copied off this server: s3://my-bucket/oneuptime/${exportName}, 4 files, \\d+ bytes, each its size here\\.`,
      ),
    );
    // Still here too: the copy takes nothing away.
    expect(run.backups).toEqual([dump, exportName].sort());
    expect(run.nodeArguments.slice(3)).toEqual([
      "--clickhouse=ok",
      "--offsite=ok",
    ]);
  });

  test("a ClickHouse folder that is not there whole is a failed copy: what of it was copied is deleted there, no older copy is deleted, and OneUptime is told the copy failed (#13028)", () => {
    const old = dumpName(daysAgo(20), "18.2.0");
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      args: ["--with-clickhouse"],
      env: { STUB_RCLONE_SHORT_FOLDER: "true" },
      remote: {
        [`my-bucket/oneuptime/${old}`]: "PGDMP",
        [`my-bucket/oneuptime/${clickhouseOf(old)}/LogItemV3Local.native`]:
          "OLD_ROWS",
      },
    });
    const dump = dumpOf(run);
    const exportName = clickhouseOf(dump);

    expect(run.status).toBe(1);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
      [dump, old, `${clickhouseOf(old)}/LogItemV3Local.native`].sort(),
    );
    expect(run.stdout).toMatch(
      new RegExp(
        `Copying ClickHouse's part of the backup off this server failed: s3://my-bucket/oneuptime/${exportName}/LogCountBaselineLocal\\.ddl is 2 bytes, and the file here \\d+\\.`,
      ),
    );
    expect(run.stdout).toContain(
      `Deleted what was copied of it there, so that it does not pass for a whole one. It is still in ${run.directory}/Backups/${exportName}.`,
    );
    expect(run.stdout).not.toContain("Deleted s3://");
    expect(run.backups).toEqual([dump, exportName].sort());
    expect(run.nodeArguments[1]).toBe("0");
    expect(run.nodeArguments.slice(3)).toEqual([
      "--clickhouse=ok",
      "--offsite=failed",
    ]);
  });

  test("a ClickHouse folder rclone cannot write is a failed copy too (#13028)", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      args: ["--with-clickhouse"],
      env: { STUB_RCLONE_FAIL: "copy" },
    });

    expect(run.status).toBe(1);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual([dumpOf(run)]);
    expect(run.stdout).toContain(
      "Copying ClickHouse's part of the backup off this server failed: rclone could not write it to s3://my-bucket/oneuptime (what it said is above).",
    );
    expect(shown(run)).not.toContain("offsite/secret+key");
    expect(run.nodeArguments).toContain("--offsite=failed");
  });

  test("the ClickHouse folders there are deleted with their dumps, by the times in their names; newer ones, and folders backup.sh did not name, are kept (#13028)", () => {
    const old = dumpName(daysAgo(20), "18.2.0");
    const recent = dumpName(daysAgo(3), "18.2.0");
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      remote: {
        [`my-bucket/oneuptime/${old}`]: "PGDMP",
        [`my-bucket/oneuptime/${clickhouseOf(old)}/LogItemV3Local.native`]:
          "OLD_ROWS",
        [`my-bucket/oneuptime/${recent}`]: "PGDMP",
        [`my-bucket/oneuptime/${clickhouseOf(recent)}/LogItemV3Local.native`]:
          "RECENT_ROWS",
        // Named as backup.sh named exports before #12903: no date to go by.
        "my-bucket/oneuptime/clickhouse-17/LogItem.native": "ROWS",
        "my-bucket/oneuptime/photos/cat.jpg": "the operator's",
      },
    });
    const dump = dumpOf(run);

    expect(run.status).toBe(0);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
      [
        dump,
        recent,
        `${clickhouseOf(recent)}/LogItemV3Local.native`,
        "clickhouse-17/LogItem.native",
        "photos/cat.jpg",
      ].sort(),
    );
    expect(run.stdout).toContain(
      `Deleted s3://my-bucket/oneuptime/${clickhouseOf(old)}, a backup's ClickHouse part: from more than BACKUP_KEEP_DAYS (14) days before this backup.`,
    );
    expect(run.nodeArguments.slice(3)).toEqual([
      "--clickhouse=skipped",
      "--offsite=ok",
    ]);
  });

  test("a native ClickHouse backup to File(...) stays in ClickHouse's volume: its record goes with the dump, the run says the backup itself was not copied, and OneUptime is told so (#13028)", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      args: ["--clickhouse-native-backup=File('clickhouse-{BACKUP}/')"],
    });
    const dump = dumpOf(run);
    const record = clickhouseOf(dump);

    expect(run.status).toBe(0);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
      [dump, `${record}/native-backup.txt`].sort(),
    );
    expect(
      run.remote[`my-bucket/oneuptime/${record}/native-backup.txt`].toString(),
    ).toContain(`destination=File('${record}/')`);
    expect(run.stdout).toContain(
      `ClickHouse's native backup was not copied off this server: ClickHouse wrote it to File('${record}/'), in its own volume, on this server, and npm run backup copies only what is in the backup folder. To have it off the server too, set CLICKHOUSE_BACKUP_DESTINATION to S3(...), or back ClickHouse up with --with-clickhouse, whose export is copied with each backup.`,
    );
    expect(run.nodeArguments.slice(3)).toEqual([
      "--clickhouse=ok",
      "--offsite=clickhouse-not-copied",
    ]);
  });

  test("a native ClickHouse backup to S3(...) is off the server already: its record, without its keys, goes with the dump, and OneUptime is told the backup was copied (#13028)", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      args: [
        "--clickhouse-native-backup=S3('https://ch-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'AKIA_CH_KEY', 'CH_SECRET_KEY')",
      ],
    });
    const dump = dumpOf(run);
    const record = clickhouseOf(dump);

    expect(run.status).toBe(0);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
      [dump, `${record}/native-backup.txt`].sort(),
    );
    expect(
      run.remote[`my-bucket/oneuptime/${record}/native-backup.txt`].toString(),
    ).not.toContain("CH_SECRET_KEY");
    expect(run.stdout).not.toContain("was not copied off this server");
    expect(shown(run)).not.toContain("CH_SECRET_KEY");
    expect(run.nodeArguments.slice(3)).toEqual([
      "--clickhouse=ok",
      "--offsite=ok",
    ]);
  });

  test("a dump that failed is not copied: the copy is skipped, and the dump's failure is what is said", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3,
      env: { STUB_DUMP: "fail" },
    });

    expect(run.status).toBe(1);
    expect(rcloneCalls(run)).toEqual([]);
    expect(run.nodeArguments[1]).toBe("1");
    expect(run.nodeArguments).toContain("--offsite=skipped");
  });

  (hasOpenssl ? test : test.skip)(
    "config.env, when asked for: encrypted with BACKUP_OFFSITE_PASSPHRASE beside the dump, read back with the command the run prints, and the passphrase on no command line",
    () => {
      const passphrase = "correct horse battery staple";
      const run = runScript(BACKUP_PATH, {
        extraConfig: S3.concat([
          "BACKUP_OFFSITE_INCLUDE_CONFIG=true",
          `BACKUP_OFFSITE_PASSPHRASE=${passphrase}`,
        ]),
      });
      const dump = dumpOf(run);
      const configCopy = dump
        .replace(/^db-/, "config-")
        .replace(/\.backup$/, ".env.enc");
      const encrypted = run.remote[`my-bucket/oneuptime/${configCopy}`];

      expect(run.status).toBe(0);
      expect(copiedTo(run, "my-bucket/oneuptime")).toEqual(
        [configCopy, dump].sort(),
      );
      expect(run.stdout).toContain(
        `Copied config.env off this server, encrypted with BACKUP_OFFSITE_PASSPHRASE: s3://my-bucket/oneuptime/${configCopy}. To read it: openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in ${configCopy} -out config.env`,
      );
      // The reminder to copy config.env yourself is left out: it is copied.
      expect(run.stdout).not.toContain("Reminder: back up config.env");
      expect(encrypted.toString("latin1")).not.toContain("DATABASE_PASSWORD");
      expect(run.databaseArguments.join("\n")).not.toContain(passphrase);
      expect(shown(run)).not.toContain(passphrase);

      const decrypted = spawnSync(
        "openssl",
        [
          "enc",
          "-d",
          "-aes-256-cbc",
          "-md",
          "sha256",
          "-pbkdf2",
          "-iter",
          "600000",
          "-pass",
          "env:PASSPHRASE",
        ],
        {
          input: encrypted,
          env: Object.assign({}, process.env, { PASSPHRASE: passphrase }),
        },
      );

      expect(decrypted.status).toBe(0);
      expect(decrypted.stdout.toString()).toContain(
        "DATABASE_PASSWORD=notarealpassword",
      );
      expect(decrypted.stdout.toString()).toContain(
        "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime",
      );
    },
  );

  test("config.env asked for without a passphrase: not copied, and said; the dump is, and the copy is reported as failed", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: S3.concat(["BACKUP_OFFSITE_INCLUDE_CONFIG=true"]),
    });

    expect(run.status).toBe(1);
    expect(copiedTo(run, "my-bucket/oneuptime")).toEqual([dumpOf(run)]);
    expect(run.stdout).toContain(
      "config.env was not copied off this server: BACKUP_OFFSITE_INCLUDE_CONFIG is true, and BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty.",
    );
    expect(run.nodeArguments).toContain("--offsite=failed");
  });

  test("SFTP: signed in with the user's key, the server known by known_hosts, both mounted read-only", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-home-"));

    try {
      fs.mkdirSync(path.join(home, ".ssh"));
      fs.writeFileSync(path.join(home, ".ssh", "id_ed25519"), "KEY");
      fs.writeFileSync(
        path.join(home, ".ssh", "known_hosts"),
        "[nas.example.com]:2222 ssh-ed25519 AAAA\n",
      );

      const run = runScript(BACKUP_PATH, {
        extraConfig: [
          "BACKUP_OFFSITE_DESTINATION=sftp://backup@nas.example.com:2222/srv/oneuptime",
        ],
        env: { HOME: home },
      });
      const dump = dumpOf(run);

      expect(run.status).toBe(0);
      expect(copiedTo(run, "srv/oneuptime")).toEqual([dump]);
      expect(run.stdout).toContain(
        `Copied off this server: sftp://backup@nas.example.com:2222/srv/oneuptime/${dump}, 5 bytes, the backup's size.`,
      );
      expect(run.rcloneEnvironment.split("\n")).toEqual(
        expect.arrayContaining([
          "RCLONE_CONFIG_OFFSITE_TYPE=sftp",
          "RCLONE_CONFIG_OFFSITE_HOST=nas.example.com",
          "RCLONE_CONFIG_OFFSITE_USER=backup",
          "RCLONE_CONFIG_OFFSITE_PORT=2222",
          "RCLONE_CONFIG_OFFSITE_KEY_FILE=/run/offsite/key",
          "RCLONE_CONFIG_OFFSITE_KNOWN_HOSTS_FILE=/run/offsite/known_hosts",
        ]),
      );
      expect(run.databaseArguments).toEqual(
        expect.arrayContaining([
          `--volume=${home}/.ssh/id_ed25519:/run/offsite/key:ro`,
          `--volume=${home}/.ssh/known_hosts:/run/offsite/known_hosts:ro`,
        ]),
      );
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  test("SFTP to a server known_hosts does not hold yet: nothing is sent, and the run says how to add it", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-home-"));

    try {
      fs.mkdirSync(path.join(home, ".ssh"));
      fs.writeFileSync(path.join(home, ".ssh", "id_ed25519"), "KEY");

      const run = runScript(BACKUP_PATH, {
        extraConfig: [
          "BACKUP_OFFSITE_DESTINATION=sftp://backup@nas.example.com/srv/oneuptime",
        ],
        env: { HOME: home },
      });

      expect(run.status).toBe(1);
      expect(rcloneCalls(run)).toEqual([]);
      expect(run.stdout).toContain(
        `${home}/.ssh/known_hosts is not there to say which server nas.example.com is. Connect to it once with ssh -p 22 backup@nas.example.com, which writes its key there, and run the backup again.`,
      );
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  test("a destination with a password in it is refused, and the password never shown", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: [
        "BACKUP_OFFSITE_DESTINATION=sftp://backup:hunter2@nas.example.com/srv",
      ],
    });

    expect(run.status).toBe(1);
    expect(rcloneCalls(run)).toEqual([]);
    expect(run.stdout).toContain(
      "BACKUP_OFFSITE_DESTINATION has a password in it, so it was not read",
    );
    expect(shown(run)).not.toContain("hunter2");
    expect(run.nodeArguments[1]).toBe("0");
    expect(run.nodeArguments).toContain("--offsite=failed");
  });

  test("a destination it cannot copy to is refused, and not shown", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: [
        "BACKUP_OFFSITE_DESTINATION=ftp://user:pa55@ftp.example.com/x",
      ],
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      "BACKUP_OFFSITE_DESTINATION is not a place npm run backup can copy to: it takes s3://<bucket>/<folder>, sftp://<user>@<host>/<folder>, or the absolute path of a folder, such as /mnt/nas/oneuptime.",
    );
    expect(shown(run)).not.toContain("pa55");
  });

  test("a folder on this server: copied there, as the user that backs up", () => {
    const nas = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-nas-"));

    try {
      const run = runScript(BACKUP_PATH, {
        extraConfig: [`BACKUP_OFFSITE_DESTINATION=${nas}/`],
      });

      expect(run.status).toBe(0);
      expect(fs.readdirSync(nas)).toEqual([dumpOf(run)]);
      expect(run.stdout).toContain(`Copied off this server: ${nas}/`);
      expect(run.databaseArguments).toEqual(
        expect.arrayContaining([
          `--volume=${nas}:/offsite`,
          `--user=${process.getuid()}:${process.getgid()}`,
        ]),
      );
    } finally {
      fs.rmSync(nas, { recursive: true, force: true });
    }
  });

  test("a folder that is not there: nothing is copied, and the run says to mount it", () => {
    const run = runScript(BACKUP_PATH, {
      extraConfig: [
        "BACKUP_OFFSITE_DESTINATION=/nonexistent/oneuptime-offsite-test",
      ],
    });

    expect(run.status).toBe(1);
    expect(rcloneCalls(run)).toEqual([]);
    expect(run.stdout).toContain(
      "BACKUP_OFFSITE_DESTINATION is /nonexistent/oneuptime-offsite-test, which is not a folder on this server: mount the share there, or make the folder, and run the backup again.",
    );
  });
});

/*
 * #12899: npm run doctor tries the destination before a night's copy does:
 * Scripts/Install/BackupOffsite.sh --test writes, reads, lists and deletes
 * a test file there, as the Enterprise Edition's destination test does.
 */
describe("Scripts/Install/BackupOffsite.sh --test (#12899)", () => {
  const S3 = [
    "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime",
    "BACKUP_OFFSITE_ACCESS_KEY_ID=AKIAOFFSITEEXAMPLE",
    "BACKUP_OFFSITE_SECRET_ACCESS_KEY=offsite/secret+key",
  ];

  const tryDestination = (extraConfig, env) => {
    return runScript(BACKUP_PATH, {
      runPath: "Scripts/Install/BackupOffsite.sh",
      args: ["--test"],
      extraConfig: extraConfig,
      env: env,
    });
  };

  // rclone's commands, in the order they ran.
  const commandsOf = (run) => {
    return run.calls
      .map((call) => {
        return / rclone\/rclone:\S+ --config=\/dev\/null (\S+)/.exec(call);
      })
      .filter(Boolean)
      .map((match) => {
        return match[1];
      });
  };

  test("it writes, reads, lists and deletes a test file there, says so, and leaves nothing behind", () => {
    const run = tryDestination(S3);

    expect(run.status).toBe(0);
    expect(commandsOf(run)).toEqual(["rcat", "cat", "lsf", "deletefile"]);
    expect(run.stdout).toContain(
      "npm run backup wrote, read, listed and deleted a test file at s3://my-bucket/oneuptime.",
    );
    expect(run.remote).toEqual({});
    expect(run.nodeArguments).toEqual([]);
    expect(run.databaseCommand).not.toMatch(/pg_dump\b/);
  });

  test("a write that fails: 1, with rclone's words, without the keys", () => {
    const run = tryDestination(S3, { STUB_RCLONE_FAIL: "rcat" });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      "npm run backup could not write a test file to s3://my-bucket/oneuptime (what rclone said is above).",
    );
    expect(run.stderr).toContain("AccessDenied for [hidden] and [hidden]");
    expect(`${run.stdout}${run.stderr}`).not.toContain("offsite/secret+key");
  });

  test("a delete that fails: 1, and it names the test file left there", () => {
    const run = tryDestination(S3, { STUB_RCLONE_FAIL: "deletefile" });

    expect(run.status).toBe(1);
    expect(run.stdout).toMatch(
      /could not delete its test file at s3:\/\/my-bucket\/oneuptime, as it does to delete copies older than BACKUP_KEEP_DAYS \(what rclone said is above\)\. Delete oneuptime-offsite-test-\S+\.txt there\./,
    );
  });

  test("config.env asked for without a passphrase: 1, though the destination takes files", () => {
    const run = tryDestination(
      S3.concat(["BACKUP_OFFSITE_INCLUDE_CONFIG=true"]),
    );

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      "npm run backup can copy backups to s3://my-bucket/oneuptime, but not config.env: BACKUP_OFFSITE_INCLUDE_CONFIG is true, and BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty.",
    );
  });

  test("a destination it cannot read: 1, before anything is sent", () => {
    const run = tryDestination(["BACKUP_OFFSITE_DESTINATION=s3://"]);

    expect(run.status).toBe(1);
    expect(commandsOf(run)).toEqual([]);
    expect(run.stdout).toContain(
      "BACKUP_OFFSITE_DESTINATION is not s3://<bucket>/<folder>",
    );
  });
});

/*
 * #12907: a backup used to count when pg_dump exited 0 and its file was not
 * empty, and nothing ever restored one. --verify, and BACKUP_VERIFY=weekly,
 * restore the dump into a scratch PostgreSQL in Docker - no network, its
 * data in a volume of its own - count its projects and remove it, and tell
 * OneUptime how it went. A dump that does not restore, and a check that
 * cannot run, end the run with an error; neither is ever told as ok.
 */
describe("backup.sh checks that a backup restores (#12907)", () => {
  const SECONDS_A_DAY = 24 * 60 * 60;

  // The dump the run made.
  const dumpOf = (run) => {
    return run.backups.find((name) => {
      return DATED_DUMP_NAME.test(name);
    });
  };

  // What the report was given after the dump, from --verified on.
  const reportedCheck = (run) => {
    return run.nodeArguments.slice(3).filter((argument) => {
      return argument.startsWith("--verif");
    });
  };

  // Every docker command of the scratch PostgreSQL, a line each.
  const scratchCalls = (run) => {
    return run.calls.filter((call) => {
      return /oneuptime-restore-check-/.test(call);
    });
  };

  const scratchName = (run) => {
    const call = scratchCalls(run)[0] || "";
    const match = /--name=(oneuptime-restore-check-[0-9]+-[0-9]+)/.exec(call);
    return match ? match[1] : "";
  };

  const marked = (secondsAgo) => {
    return {
      "Backups/.restore-checked": `${Math.floor(Date.now() / 1000) - secondsAgo}\n`,
    };
  };

  test("--verify: restored into a scratch PostgreSQL with no network, its projects counted, the scratch removed, and OneUptime told it restores", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: { STUB_SCRATCH_RESTORE_SECONDS: "0" },
    });
    const dump = dumpOf(run);
    const name = scratchName(run);

    expect(run.status).toBe(0);
    expect(name).not.toBe("");
    expect(run.stdout).toContain(`Checking that ${dump} restores`);

    // The dump's name as it is written, then how long the restore took.
    expect(run.stdout).toContain(
      `Restore check passed: ${dump} restored in 0 s, with 3 projects. The scratch PostgreSQL is removed.`,
    );

    const calls = scratchCalls(run);

    // Started in postgres:15, the image backup.sh dumps with, cut off from every network, the backups read-only.
    expect(calls[0]).toMatch(
      /^docker run --detach --rm --network=none --name=oneuptime-restore-check-\S+ .*-e POSTGRES_HOST_AUTH_METHOD=trust --volume=\S+\/Backups:\/backups:ro postgres:15$/,
    );
    // The dump restored as restore.sh restores one, stopping at the first error.
    expect(calls).toContainEqual(
      `docker exec ${name} pg_restore --no-owner --no-acl --no-comments --no-publications --no-subscriptions --no-security-labels --exit-on-error --host=127.0.0.1 --username=postgres --dbname=restore_check /backups/${dump}`,
    );
    // Removed, with its volume, last.
    expect(calls[calls.length - 1]).toBe(`docker rm --force --volumes ${name}`);

    expect(reportedCheck(run)).toEqual(["--verified=ok", "--verify-seconds=0"]);
    // When the check passed is kept, for BACKUP_VERIFY=weekly.
    expect(run.backups).toContain(".restore-checked");
    expect(run.backups).toContain(dump);
  });

  test("--verify on an install that runs PostgreSQL 17: restored into postgres:17, the version that dumped it, as pg_restore reads no dump of a newer major version (#12893)", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--verify"],
      extraConfig: ["POSTGRES_VERSION=17"],
      env: { STUB_SCRATCH_RESTORE_SECONDS: "0" },
    });

    expect(run.status).toBe(0);
    expect(scratchCalls(run)[0]).toMatch(/ postgres:17$/);
    expect(reportedCheck(run)).toEqual(["--verified=ok", "--verify-seconds=0"]);
  });

  test("how long the restore took, to the second, as OneUptime is told it: said in seconds under a minute, and from a minute in minutes, rounded up", () => {
    for (const [seconds, said] of [
      [59, "59 s"],
      [60, "1 min"],
      [61, "2 min"],
    ]) {
      const run = runScript(BACKUP_PATH, {
        args: ["--verify"],
        env: { STUB_SCRATCH_RESTORE_SECONDS: String(seconds) },
      });

      expect(run.status).toBe(0);
      expect(run.stdout).toContain(
        `Restore check passed: ${dumpOf(run)} restored in ${said}, with 3 projects.`,
      );
      expect(reportedCheck(run)).toEqual([
        "--verified=ok",
        `--verify-seconds=${seconds}`,
      ]);
    }

    // A restore that fails is timed as well.
    const failed = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: { STUB_RESTORE: "fail", STUB_SCRATCH_RESTORE_SECONDS: "42" },
    });

    expect(failed.status).toBe(1);
    expect(reportedCheck(failed)).toEqual([
      "--verified=failed",
      "--verify-seconds=42",
    ]);
  });

  test("a dump that does not restore: said, OneUptime told, the run ends with an error, and the dump and nothing else is kept", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: { STUB_RESTORE: "fail", STUB_SCRATCH_RESTORE_SECONDS: "0" },
    });
    const dump = dumpOf(run);
    const name = scratchName(run);

    expect(run.status).toBe(1);
    expect(run.stdout).toContain("Backup completed successfully:");
    expect(run.stdout).toContain(
      `Restore check failed: pg_restore stopped with 2 restoring ${dump}, so this backup does not restore`,
    );
    expect(run.stdout).not.toContain("Restore check passed");
    expect(reportedCheck(run)).toEqual([
      "--verified=failed",
      "--verify-seconds=0",
    ]);
    // pg_dump's own outcome is still the backup's.
    expect(run.nodeArguments[1]).toBe("0");
    expect(run.backups).toContain(dump);
    expect(run.backups).not.toContain(".restore-checked");
    expect(run.calls).toContain(`docker rm --force --volumes ${name}`);
  });

  test("a copy with no projects table is no backup of OneUptime's database: failed", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: { STUB_PG_PROJECTS: "", STUB_SCRATCH_RESTORE_SECONDS: "0" },
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain("but it holds no projects table to read");
    expect(reportedCheck(run)).toEqual([
      "--verified=failed",
      "--verify-seconds=0",
    ]);
  });

  test("a check that cannot run says why, is told as unchecked - never as ok - and ends the run with an error", () => {
    const noDocker = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: { STUB_SCRATCH_RUN_EXIT: "125" },
    });
    const notStarted = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: {
        STUB_SCRATCH_READY_EXIT: "2",
        BACKUP_VERIFY_READY_SECONDS: "1",
      },
    });

    expect(noDocker.stdout).toContain(
      "Restore check not run: Docker did not start a scratch PostgreSQL (postgres:15).",
    );
    expect(notStarted.stdout).toContain(
      "Restore check not run: the scratch PostgreSQL did not start within 1 seconds.",
    );

    for (const run of [noDocker, notStarted]) {
      expect(run.status).toBe(1);
      expect(run.stdout).toContain("Backup completed successfully:");
      expect(reportedCheck(run)).toEqual(["--verified=unchecked"]);
      expect(run.calls.join("\n")).not.toMatch(/ pg_restore /);
      expect(run.calls).toContain(
        `docker rm --force --volumes ${scratchName(run)}`,
      );
      expect(run.backups).not.toContain(".restore-checked");
    }
  });

  test("no room for the restored database beside 2 GB to spare: not restored, and said how much it needs", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: {
        // A 10 GB database, and 12 GB free: it needs 12 GB, and 2 GB besides.
        STUB_PG_DATABASE_SIZE: String(10 * 1024 ** 3),
        STUB_SCRATCH_AVAILABLE_KB: String(12 * 1024 ** 2),
      },
    });

    expect(run.status).toBe(1);
    expect(run.stdout).toContain(
      "Restore check not run: the disk Docker keeps the scratch PostgreSQL on has 12.0 GB free, and restoring this backup needs about 12.0 GB (the database's size and a fifth more) with 2.0 GB to spare",
    );
    expect(run.calls.join("\n")).not.toMatch(/ pg_restore /);
    expect(reportedCheck(run)).toEqual(["--verified=unchecked"]);

    const roomy = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: {
        STUB_PG_DATABASE_SIZE: String(10 * 1024 ** 3),
        STUB_SCRATCH_AVAILABLE_KB: String(14 * 1024 ** 2 + 1),
      },
    });

    expect(roomy.status).toBe(0);
    expect(reportedCheck(roomy)[0]).toBe("--verified=ok");
  });

  test("a dump that was not made is not checked", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--verify"],
      env: { STUB_DUMP: "fail" },
    });

    expect(run.status).toBe(1);
    expect(scratchCalls(run)).toEqual([]);
    expect(reportedCheck(run)).toEqual([]);
  });

  test("BACKUP_VERIFY=weekly: a run checks its dump when no check passed in the last week, and says checks run weekly either way", () => {
    const weekly = ["BACKUP_VERIFY=weekly"];
    const never = runScript(BACKUP_PATH, {
      extraConfig: weekly,
      env: { STUB_SCRATCH_RESTORE_SECONDS: "0" },
    });
    const yesterday = runScript(BACKUP_PATH, {
      extraConfig: weekly,
      files: marked(SECONDS_A_DAY),
    });
    const lastWeek = runScript(BACKUP_PATH, {
      extraConfig: weekly,
      files: marked(7 * SECONDS_A_DAY),
    });

    expect(never.status).toBe(0);
    expect(reportedCheck(never)).toEqual([
      "--verified=ok",
      "--verify-seconds=0",
      "--verify-weekly=true",
    ]);

    expect(yesterday.status).toBe(0);
    expect(scratchCalls(yesterday)).toEqual([]);
    expect(reportedCheck(yesterday)).toEqual(["--verify-weekly=true"]);

    expect(lastWeek.status).toBe(0);
    expect(reportedCheck(lastWeek)[0]).toBe("--verified=ok");
  });

  test("without --verify or BACKUP_VERIFY nothing is checked; a BACKUP_VERIFY that is not weekly is said, and checks nothing", () => {
    const plain = runScript(BACKUP_PATH);
    const typo = runScript(BACKUP_PATH, {
      extraConfig: ["BACKUP_VERIFY=daily"],
    });

    for (const run of [plain, typo]) {
      expect(run.status).toBe(0);
      expect(scratchCalls(run)).toEqual([]);
      expect(reportedCheck(run)).toEqual([]);
    }

    expect(typo.stdout).toContain(
      'No weekly restore check: BACKUP_VERIFY is "daily" in config.env, which is neither weekly nor empty.',
    );
  });

  test("config.example.env ships BACKUP_VERIFY empty: off until it is turned on", () => {
    expect(readEnvExample("BACKUP_VERIFY")).toBe("");
  });
});

describe("restore.sh runs from its own folder (#12897)", () => {
  test("a backup named by a path is read from where it was started; the rest is the installation's", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      from: "Backups",
      args: ["./db-2026-12-01T0215Z-v18.3.0.backup"],
      files: { "Backups/db-2026-12-01T0215Z-v18.3.0.backup": "PGDMP" },
      env: { STUB_APP_VERSION: "18.3.0" },
    });

    expect(run.stdout).toContain("db-2026-12-01T0215Z-v18.3.0.backup");
    expect(run.status).toBe(0);
    expect(
      run.calls.some((call) => {
        return RESTORE_INTO.test(call);
      }),
    ).toBe(true);
  });
});

describe("restore.sh restores the newest backup unless told which, and says how old it is (#12903)", () => {
  const STOCK_CONFIG = [
    "DATABASE_PASSWORD=notarealpassword",
    "DATABASE_RESTORE_DIRECTORY=./Backups",
    "DATABASE_RESTORE_FILENAME=",
    "",
  ];
  const newest = dumpName(daysAgo(1), "18.3.0");
  const older = dumpName(daysAgo(4), "18.2.0");
  const dumps = {
    [`Backups/${older}`]: "PGDMP",
    [`Backups/${newest}`]: "PGDMPPGDMP",
    "Backups/db-17.backup": { content: "PGDMP", mtime: daysAgo(40) },
  };

  /** The value printed on the summary's `label` line, or undefined. */
  function summaryLine(stdout, label) {
    const line = stdout.split("\n").find((candidate) => {
      return candidate.startsWith(`  ${label.padEnd(15)} : `);
    });
    return line === undefined ? undefined : line.slice(20);
  }

  test("with DATABASE_RESTORE_FILENAME empty, it picks the newest, and says when it was made and how old it is before it asks", () => {
    const run = runScript(RESTORE_PATH, {
      input: "n\n",
      skipDumpFixture: true,
      files: dumps,
      config: STOCK_CONFIG,
    });

    /*
     * Declined: it said all this, asked, and restored nothing. Before it
     * asked, pg_restore only read the backup: its list, and the data its
     * ENCRYPTION_SECRET is checked with (#12874).
     */
    expect(run.status).toBe(1);
    expect(changesMade(run)).toEqual([]);
    expect(
      run.calls.filter((call) => {
        return /\/pg_restore\b/.test(call);
      }),
    ).toEqual([
      expect.stringMatching(/\/pg_restore --list /),
      expect.stringMatching(/\/pg_restore --data-only /),
    ]);
    expect(summaryLine(run.stdout, "Dump file")).toMatch(
      new RegExp(`/Backups/${escapeRegExp(newest)}$`),
    );
    expect(summaryLine(run.stdout, "Made")).toMatch(
      new RegExp(
        `^${daysAgo(1).toISOString().slice(0, 10)} 12:00 UTC, (\\d+ hours|\\d+ days) old, 10 bytes, made by OneUptime 18\\.3\\.0$`,
      ),
    );
    expect(summaryLine(run.stdout, "Chosen")).toBe(
      "the newest backup in the folder, as DATABASE_RESTORE_FILENAME is empty",
    );
    expect(summaryLine(run.stdout, "Not the newest")).toBeUndefined();
  });

  test("it lists the five newest backups, newest first, and how to pick another", () => {
    const seven = [1, 2, 3, 4, 5, 6, 7].map((days) => {
      return dumpName(daysAgo(days), "18.3.0");
    });
    const run = runScript(RESTORE_PATH, {
      input: "n\n",
      skipDumpFixture: true,
      files: Object.fromEntries(
        seven.map((name) => {
          return [`Backups/${name}`, "PGDMP"];
        }),
      ),
      config: STOCK_CONFIG,
    });
    const lines = run.stdout.split("\n");
    const start = lines.findIndex((line) => {
      return line.startsWith("The newest backups in ");
    });

    expect(start).toBeGreaterThanOrEqual(0);
    expect(
      lines.slice(start + 1, start + 6).map((line) => {
        return line.trim().split(":")[0];
      }),
    ).toEqual(seven.slice(0, 5));
    expect(lines[start + 6]).toBe(
      "To restore another one, run npm run restore -- <its file name>.",
    );
  });

  test.each([
    [
      "DATABASE_RESTORE_FILENAME",
      { extraConfig: ["DATABASE_RESTORE_FILENAME=db-17.backup"] },
      "DATABASE_RESTORE_FILENAME in config.env",
    ],
    [
      "the command line",
      { args: ["db-17.backup"] },
      "named on the command line",
    ],
  ])(
    "a db-DD.backup from before is still restored by name, from %s, and it says a newer one is there",
    (_where, how, chosen) => {
      const run = runScript(RESTORE_PATH, {
        input: "y\n",
        skipDumpFixture: true,
        files: dumps,
        config: STOCK_CONFIG.concat(how.extraConfig || []),
        args: how.args,
      });

      expect(run.status).toBe(0);
      expect(run.databaseArguments).toContain(
        `${CONTAINER_DATA_DIR}/db-17.backup`,
      );
      expect(summaryLine(run.stdout, "Made")).toMatch(
        /, (\d+) days old, 5 bytes, its name does not say which OneUptime made it$/,
      );
      expect(summaryLine(run.stdout, "Chosen")).toBe(chosen);
      expect(summaryLine(run.stdout, "Not the newest")).toMatch(
        new RegExp(`^${escapeRegExp(newest)} is newer: `),
      );
    },
  );

  test("DATABASE_RESTORE_FILENAME=db-31.backup, the default an install from before keeps, restores the newest, and says why", () => {
    const files = Object.assign({}, dumps, {
      "Backups/db-31.backup": { content: "PGDMP", mtime: daysAgo(35) },
    });
    const kept = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: files,
      extraConfig: ["DATABASE_RESTORE_FILENAME=db-31.backup"],
    });
    const named = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: files,
      args: ["db-31.backup"],
    });

    expect(kept.status).toBe(0);
    expect(kept.databaseArguments).toContain(`${CONTAINER_DATA_DIR}/${newest}`);
    expect(summaryLine(kept.stdout, "Chosen")).toBe(
      "the newest backup in the folder: DATABASE_RESTORE_FILENAME=db-31.backup is the default older releases shipped, not a choice (npm run restore -- db-31.backup restores that one)",
    );
    expect(named.status).toBe(0);
    expect(named.databaseArguments).toContain(
      `${CONTAINER_DATA_DIR}/db-31.backup`,
    );
  });

  test("a backup named by its path is read where it is", () => {
    const elsewhere = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-elsewhere-"),
    );

    try {
      fs.writeFileSync(path.join(elsewhere, older), "PGDMP");
      const run = runScript(RESTORE_PATH, {
        input: "y\n",
        skipDumpFixture: true,
        files: dumps,
        config: STOCK_CONFIG,
        args: [path.join(elsewhere, older)],
      });

      expect(run.status).toBe(0);
      expect(run.databaseArguments).toContain(
        `--volume=${elsewhere}:${CONTAINER_DATA_DIR}`,
      );
      expect(run.databaseArguments).toContain(`${CONTAINER_DATA_DIR}/${older}`);
    } finally {
      fs.rmSync(elsewhere, { recursive: true, force: true });
    }
  });

  test("a folder with no backup says so, and restores nothing", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      config: STOCK_CONFIG,
    });

    expect(run.status).toBe(1);
    expect(run.databaseCommand).toBe("");
    expect(run.stderr).toContain("Restore failed: there is no backup in ");
  });

  test("a backup that is not there says so, and lists the ones that are", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: dumps,
      config: STOCK_CONFIG,
      args: ["db-05.backup"],
    });

    expect(run.status).toBe(1);
    expect(run.databaseCommand).toBe("");
    expect(run.stderr).toContain("backup file not found or empty");
    expect(run.stdout).toContain(`  ${newest}: `);
  });
});

/*
 * #12896: restore.sh used to pg_restore --clean --if-exists into the live
 * database. --clean drops only what the dump holds, so a table a newer
 * release had added kept the tables it refers to, and the database became a
 * mix of two points in time. It now restores as the Enterprise restore does:
 * into a new database, brought up to this OneUptime with npm run migrate,
 * which takes the live one's place only once all that worked, with
 * OneUptime stopped meanwhile. A step that fails says which it was, and
 * leaves the live database as it was. RestoreRuntime.test.js runs it
 * against a real PostgreSQL.
 */
describe("restore.sh restores into a new database and switches to it (#12896)", () => {
  /** Where in a run's calls the first one matching `pattern` is, or -1. */
  function indexOf(run, pattern) {
    return run.calls.findIndex((call) => {
      return pattern.test(call);
    });
  }

  /** The time in the names of the databases a run made, as it wrote it. */
  function restoreTimeOf(run) {
    const create = run.calls.find((call) => {
      return call.includes("CREATE DATABASE");
    });
    return /_restore_(\d{14})"/.exec(create)[1];
  }

  /** Every statement a run gave psql that renames a database, in order. */
  function renamesIn(run) {
    return run.databaseArguments.filter((argument) => {
      return / RENAME TO /.test(argument);
    });
  }

  test("it restores the backup into <name>_restore_<time>, made with the current database's encoding", () => {
    const before = Date.now();
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_PG_FACTS: "true|LATIN1|0|true|postgres" },
    });
    const time = restoreTimeOf(run);
    const made = Date.UTC(
      Number(time.slice(0, 4)),
      Number(time.slice(4, 6)) - 1,
      Number(time.slice(6, 8)),
      Number(time.slice(8, 10)),
      Number(time.slice(10, 12)),
      Number(time.slice(12, 14)),
    );

    expect(run.status).toBe(0);
    // In UTC, when it ran.
    expect(made).toBeGreaterThanOrEqual(before - 1000);
    expect(made).toBeLessThanOrEqual(Date.now());
    expect(run.databaseArguments).toContain(
      `--command=CREATE DATABASE "oneuptimedb_restore_${time}" TEMPLATE template0 ENCODING 'LATIN1'`,
    );
    expect(
      run.calls.find((call) => {
        return RESTORE_INTO.test(call);
      }),
    ).toContain(
      `--dbname=postgresql://postgres@localhost:5432/oneuptimedb_restore_${time} ${CONTAINER_DATA_DIR}/db-31.backup`,
    );
  });

  test("what it restores belongs to the user OneUptime connects as", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["DATABASE_USERNAME=oneuptime_owner"],
    });
    const time = restoreTimeOf(run);

    expect(run.status).toBe(0);
    expect(run.databaseArguments).toContain(
      `--command=CREATE DATABASE "oneuptimedb_restore_${time}" OWNER "oneuptime_owner" TEMPLATE template0 ENCODING 'UTF8'`,
    );
    expect(run.databaseArguments).toContain("--role=oneuptime_owner");
  });

  // A server on which OneUptime never ran, with the config.env of one set up before 18.8.
  test("on a new server the migrations take their locks without the Valkey config.env names, and config.env stays as it is (#20971)", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["VALKEY_HOST=valkey"],
      env: { STUB_RUNNING: "postgres clickhouse" },
    });
    const migrated = run.calls.filter((call) => {
      return call.endsWith(" app migrate");
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain("Restore Completed");
    expect(migrated).toHaveLength(1);
    expect(migrated[0]).toContain(" -e VALKEY_HOST= -e REDIS_HOST= app ");
    expect(run.configAfter).toMatch(/^VALKEY_HOST=valkey$/m);
  });

  test("it brings the restored database up to this OneUptime, and only then puts it in the current one's place", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });
    const time = restoreTimeOf(run);
    const restored = indexOf(run, RESTORE_INTO);
    const migrated = run.calls.indexOf(
      `docker compose run --rm -T -e DATABASE_NAME=oneuptimedb_restore_${time} -e VALKEY_HOST= -e REDIS_HOST= app migrate`,
    );
    const switched = indexOf(run, / RENAME TO /);
    const switchStatements = run.databaseArguments.slice(
      run.databaseArguments.indexOf(
        `--command=ALTER DATABASE "oneuptimedb" WITH ALLOW_CONNECTIONS false`,
      ),
    );

    expect(run.status).toBe(0);
    expect(restored).toBeGreaterThan(-1);
    expect(migrated).toBeGreaterThan(restored);
    expect(switched).toBeGreaterThan(migrated);
    // The current database takes no new connections, the ones it has end,
    // both names change in one transaction, and it takes connections again.
    expect(switchStatements[1]).toMatch(
      /^--command=DO \$\$ .*pg_terminate_backend/,
    );
    expect(switchStatements.slice(2, 4)).toEqual([
      `--command=ALTER DATABASE "oneuptimedb" RENAME TO "oneuptimedb_old_${time}"; ALTER DATABASE "oneuptimedb_restore_${time}" RENAME TO "oneuptimedb"`,
      `--command=ALTER DATABASE "oneuptimedb_old_${time}" WITH ALLOW_CONNECTIONS true`,
    ]);
    expect(renamesIn(run)).toHaveLength(1);
    expect(run.stdout).toContain(
      `The database from before the restore is kept as oneuptimedb_old_${time}. Once you are satisfied with the restored data, drop it:`,
    );
    expect(run.stdout).toContain(
      `  docker compose exec postgres psql -U postgres -d postgres -c 'DROP DATABASE "oneuptimedb_old_${time}"'`,
    );
  });

  test("it stops OneUptime before it changes anything, and starts it with npm start once the restored database is in place", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: {
        STUB_RUNNING:
          "app ingress probe-1 global-runner postgres valkey clickhouse clamav",
      },
    });
    const stopped = run.calls.indexOf(
      "docker compose stop app ingress probe-1 global-runner",
    );
    const changes = changesMade(run);

    expect(run.status).toBe(0);
    // The datastores keep running: the restore needs them.
    expect(changes[0]).toBe(
      "docker compose stop app ingress probe-1 global-runner",
    );
    expect(stopped).toBeLessThan(indexOf(run, /\/usr\/bin\/pg_dump /));
    expect(stopped).toBeLessThan(indexOf(run, /CREATE DATABASE/));
    expect(changes[changes.length - 1]).toBe("npm start");
    expect(run.calls.indexOf("npm start")).toBeGreaterThan(
      indexOf(run, / RENAME TO /),
    );
  });

  test("with PostgreSQL of its own, it says how to drop the database it kept in SQL, not through this Docker Compose", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["DATABASE_RESTORE_HOST=db.internal.example.com"],
    });
    const time = restoreTimeOf(run);

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toContain(
      `@db.internal.example.com:5432/oneuptimedb_restore_${time} `,
    );
    expect(run.stdout).toContain(
      `\n  DROP DATABASE "oneuptimedb_old_${time}";\n`,
    );
    expect(run.stdout).not.toContain("docker compose exec postgres");
  });

  test("on a server without Node.js, Docker Compose starts OneUptime and waits for its health checks", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n", withoutNode: true });

    expect(run.status).toBe(0);
    expect(run.npmCommand).toBe("");
    expect(run.calls[run.calls.length - 1]).toBe(
      "docker compose up --remove-orphans -d --wait",
    );
  });

  test("OneUptime that was not running is left stopped, and told how to start", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_RUNNING: "postgres valkey clickhouse" },
    });

    expect(run.status).toBe(0);
    expect(indexOf(run, /^docker compose (stop|start|up) |^npm /)).toBe(-1);
    expect(run.stdout).toContain(
      "OneUptime was not running: start it with npm start.",
    );
  });

  test("it saves the current database to Backups/before-restore-<time>Z-v<version>.backup first, unless --no-safety-backup", () => {
    const saved = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_APP_VERSION: "18.3.0" },
    });
    const copy = saved.backups.find((file) => {
      return file.startsWith("before-restore-");
    });
    const dumped = indexOf(
      saved,
      /\/usr\/bin\/pg_dump --format=custom --dbname=postgresql:\/\/postgres@localhost:5432\/oneuptimedb /,
    );

    expect(saved.status).toBe(0);
    expect(copy).toMatch(
      /^before-restore-\d{4}-\d{2}-\d{2}T\d{4}Z-v18\.3\.0\.backup$/,
    );
    expect(dumped).toBeGreaterThan(indexOf(saved, /^docker compose stop /));
    expect(dumped).toBeLessThan(indexOf(saved, /CREATE DATABASE/));
    expect(saved.stdout).toContain(`npm run restore -- ${copy} restores it.`);

    const unsaved = runScript(RESTORE_PATH, {
      input: "y\n",
      args: ["--no-safety-backup"],
    });

    expect(unsaved.status).toBe(0);
    expect(unsaved.databaseCommand).not.toMatch(/pg_dump/);
    expect(
      unsaved.backups.filter((file) => {
        return file.startsWith("before-restore-");
      }),
    ).toEqual([]);
  });

  test("a folder with no room for that copy stops the restore before the database is touched", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: {
        [`Backups/${dumpName(daysAgo(1), "18.3.0")}`]: "x".repeat(10240),
      },
      env: { STUB_DF_AVAILABLE_KB: "11", STUB_APP_VERSION: "18.3.0" },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      "Restore failed at: Saving the current database to before-restore-",
    );
    expect(run.stderr).toContain("has 11.0 KB free");
    expect(run.stderr).toContain("npm run restore -- --no-safety-backup");
    expect(indexOf(run, /CREATE DATABASE|\/usr\/bin\/pg_dump /)).toBe(-1);
    expect(run.calls[run.calls.length - 1]).toBe(
      "docker compose start app ingress",
    );
  });

  test.each([
    [
      "the backup does not read",
      { STUB_LIST_EXIT: "1" },
      "Checking the backup",
      1,
      false,
      false,
    ],
    [
      "PostgreSQL does not answer",
      { STUB_PG_CONNECT_EXIT: "2" },
      "Checking PostgreSQL",
      1,
      false,
      false,
    ],
    [
      "the copy of the current database fails half way",
      { STUB_DUMP: "fail-after-writing" },
      "Saving the current database to before-restore-",
      1,
      true,
      false,
    ],
    [
      "PostgreSQL makes no new database",
      { STUB_PG_CREATE_EXIT: "1" },
      "Restoring the backup into a new database, oneuptimedb_restore_",
      1,
      true,
      false,
    ],
    [
      "pg_restore fails",
      { STUB_RESTORE: "fail" },
      "Restoring the backup into a new database, oneuptimedb_restore_",
      2,
      true,
      true,
    ],
    [
      "the migrations fail",
      { STUB_MIGRATE_EXIT: "1" },
      "Bringing oneuptimedb_restore_",
      1,
      true,
      true,
    ],
    [
      "the switch fails",
      { STUB_PG_RENAME_EXIT: "1" },
      "Switching oneuptimedb to the restored database",
      1,
      true,
      true,
    ],
  ])(
    "when %s, it says which step failed, drops what it made, starts what it stopped and leaves the database as it was",
    (_what, env, step, status, stopsFirst, madeOne) => {
      const run = runScript(RESTORE_PATH, { input: "y\n", env: env });
      const dropped = indexOf(
        run,
        /DROP DATABASE IF EXISTS "oneuptimedb_restore_\d{14}"/,
      );
      const stopped = indexOf(run, /^docker compose stop /);

      expect(run.status).toBe(status);
      expect(run.stderr).toContain(`Restore failed at: ${step}`);
      expect(run.stderr).toContain("oneuptimedb was not changed.");
      expect(run.stdout).not.toContain("Restore Completed");
      expect(run.npmCommand).toBe("");
      // No copy of the current database left half written.
      expect(
        run.backups.filter((file) => {
          return file.endsWith(".partial");
        }),
      ).toEqual([]);

      // Renamed nothing: the one rename tried, when the switch fails, was undone with its transaction.
      expect(renamesIn(run)).toHaveLength(step.startsWith("Switching") ? 1 : 0);

      if (madeOne) {
        expect(dropped).toBeGreaterThan(indexOf(run, /CREATE DATABASE/));
        expect(run.stderr).toMatch(
          /The new database oneuptimedb_restore_\d{14} was dropped\./,
        );
      } else {
        expect(dropped).toBe(-1);
      }

      if (stopsFirst) {
        expect(stopped).toBeGreaterThan(-1);
        expect(run.calls[run.calls.length - 1]).toBe(
          "docker compose start app ingress",
        );
      } else {
        expect(changesMade(run)).toEqual([]);
      }
    },
  );

  test("if OneUptime does not start on the restored database, the one from before goes back in its place", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_NPM_EXIT: "1" },
    });
    const time = restoreTimeOf(run);

    expect(run.status).toBe(1);
    expect(run.stderr).toContain("Restore failed at: Starting OneUptime.");
    expect(renamesIn(run)).toEqual([
      `--command=ALTER DATABASE "oneuptimedb" RENAME TO "oneuptimedb_old_${time}"; ALTER DATABASE "oneuptimedb_restore_${time}" RENAME TO "oneuptimedb"`,
      `--command=ALTER DATABASE "oneuptimedb" RENAME TO "oneuptimedb_restore_${time}"; ALTER DATABASE "oneuptimedb_old_${time}" RENAME TO "oneuptimedb"`,
    ]);
    expect(run.stderr).toContain(
      `The database from before the restore is back as oneuptimedb, and OneUptime was started on it. The restored one is kept as oneuptimedb_restore_${time}.`,
    );
    // Stopped again after npm start, before the switch back, and started on the database from before.
    const stoppedAgain = run.calls.lastIndexOf(
      "docker compose stop app ingress",
    );
    expect(stoppedAgain).toBeGreaterThan(run.calls.indexOf("npm start"));
    expect(stoppedAgain).toBeLessThan(
      indexOf(run, /"oneuptimedb_old_\d{14}" RENAME TO "oneuptimedb"/),
    );
    expect(run.calls[run.calls.length - 1]).toBe(
      "docker compose start app ingress",
    );
  });

  test("a backup a newer OneUptime made is refused before anything changes; an older one's is brought up to this one", () => {
    const refused = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: { [`Backups/${dumpName(daysAgo(1), "18.4.0")}`]: "PGDMP" },
      env: { STUB_APP_VERSION: "18.3.0" },
    });

    expect(refused.status).toBe(1);
    expect(refused.stderr).toContain(
      "OneUptime 18.4.0 made this backup, which is newer than this installation (18.3.0). Update OneUptime first",
    );
    expect(changesMade(refused)).toEqual([]);

    const older = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: { [`Backups/${dumpName(daysAgo(1), "18.2.0")}`]: "PGDMP" },
      env: { STUB_APP_VERSION: "18.3.0" },
    });

    expect(older.status).toBe(0);
    expect(older.stdout).toContain(
      "OneUptime 18.2.0 made it. The restore brings its data up to 18.3.0.",
    );
  });

  test("--rollback, npm run rollback's step: the backup keeps its release's schema, and OneUptime stays stopped for that release to start on it (#12887)", () => {
    const name = dumpName(daysAgo(1), "18.2.0");
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      files: { [`Backups/${name}`]: "PGDMP" },
      args: ["--rollback", name],
      env: {
        STUB_APP_VERSION: "18.3.0",
        STUB_RUNNING: "app ingress probe-1 postgres valkey clickhouse",
      },
    });
    const changes = changesMade(run);

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "OneUptime 18.2.0 made it, and goes back on it as it is.",
    );
    expect(run.stdout).not.toContain("The restore brings its data up to");
    expect(run.stdout).toContain(
      "  - It keeps the schema of the release that made it: nothing brings it up to OneUptime 18.3.0.",
    );
    expect(run.stdout).toContain(
      "  - OneUptime stays stopped, for the release that made the backup to start on it.",
    );
    // Stopped, saved, restored, switched and the caches cleared - and then
    // neither migrated nor started.
    expect(changes[0]).toBe("docker compose stop app ingress probe-1");
    expect(indexOf(run, / RENAME TO /)).toBeGreaterThan(
      indexOf(run, RESTORE_INTO),
    );
    expect(changes[changes.length - 1]).toBe(
      "docker compose exec -T -e RESTORE_VALKEY_DB=0 valkey sh -s",
    );
    expect(
      indexOf(run, / app migrate$|^npm |^docker compose (start|up) /),
    ).toBe(-1);
    expect(run.backups).toContainEqual(
      expect.stringMatching(/^before-restore-.*-v18\.3\.0\.backup$/),
    );
    expect(run.stdout).toContain(
      "OneUptime is stopped. npm run rollback starts 18.2.0 on it next. To start it yourself, check out the tag 18.2.0, set APP_TAG in config.env to 18.2.0, and run npm start. npm start alone would start 18.3.0 on it, and bring the data up to it.",
    );
    expect(run.stdout).not.toContain("OneUptime was not running");
  });

  test("--rollback names the Enterprise Edition's tag to start, a release when the backup's name says none, and restores only OneUptime's own database", () => {
    const enterprise = runScript(RESTORE_PATH, {
      input: "y\n",
      args: ["--rollback"],
      extraConfig: ["APP_TAG=enterprise-release"],
      env: { STUB_APP_VERSION: "18.3.0" },
    });

    expect(enterprise.status).toBe(0);
    expect(enterprise.stdout).toContain(
      "The release that made it goes back on it as it is.",
    );
    expect(enterprise.stdout).toContain(
      "OneUptime is stopped. npm run rollback starts the release that made the backup on it next. To start it yourself, check out the tag <its version>, set APP_TAG in config.env to enterprise-<its version>, and run npm start.",
    );

    const other = runScript(RESTORE_PATH, {
      input: "y\n",
      args: ["--rollback"],
      extraConfig: ["DATABASE_RESTORE_NAME=reportsdb"],
    });

    expect(other.status).toBe(1);
    expect(other.stderr).toContain(
      "Restore aborted: --rollback restores the database OneUptime runs on, oneuptimedb, and DATABASE_RESTORE_NAME is reportsdb. Nothing was changed.",
    );
    expect(other.databaseCommand).toBe("");
  });

  test("a user that may not create databases is told so, as the Enterprise restore tells it, before anything changes", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_PG_FACTS: "false|UTF8|0|true|postgres" },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      "The database user postgres may not create databases, which a restore needs: it restores into a new database beside the current one. Run ALTER USER postgres CREATEDB; and try again.",
    );
    expect(changesMade(run)).toEqual([]);
  });

  test("a user that may not rename the database (not its owner, nor a superuser) is told so before anything changes, not once the backup is restored", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_PG_FACTS: "true|UTF8|0|false|oneuptime" },
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain("Restore failed at: Checking PostgreSQL.");
    expect(run.stderr).toContain(
      "The database user postgres may not rename oneuptimedb, which a restore needs: it puts the restored database in its place. oneuptimedb belongs to oneuptime: set DATABASE_RESTORE_USERNAME and DATABASE_RESTORE_PASSWORD in config.env to that user, or to a superuser, and try again.",
    );
    // Before it asks.
    expect(run.stdout).not.toContain("How it restores:");
    expect(changesMade(run)).toEqual([]);
  });

  test("a database that is not there yet is made from the backup under its name", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_PG_FACTS: "true||0|true|" },
    });
    const time = restoreTimeOf(run);

    expect(run.status).toBe(0);
    expect(run.databaseArguments).toContain(
      `--command=CREATE DATABASE "oneuptimedb_restore_${time}" TEMPLATE template0 ENCODING 'UTF8'`,
    );
    expect(renamesIn(run)).toEqual([
      `--command=ALTER DATABASE "oneuptimedb_restore_${time}" RENAME TO "oneuptimedb"`,
    ]);
    // Nothing to copy first, and nothing kept.
    expect(run.databaseCommand).not.toMatch(/pg_dump/);
    expect(run.stdout).not.toContain("_old_");
  });

  test("a database OneUptime does not use is restored with OneUptime left running", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["DATABASE_RESTORE_NAME=reportsdb"],
    });
    const time = restoreTimeOf(run);

    expect(run.status).toBe(0);
    expect(renamesIn(run)).toEqual([
      `--command=ALTER DATABASE "reportsdb" RENAME TO "reportsdb_old_${time}"; ALTER DATABASE "reportsdb_restore_${time}" RENAME TO "reportsdb"`,
    ]);
    expect(
      indexOf(run, /^docker compose (stop|start|run|up) | valkey sh -s$|^npm /),
    ).toBe(-1);
  });

  test("it clears the permissions OneUptime cached from the data before, in Valkey, and goes on when it cannot", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });

    expect(run.status).toBe(0);
    expect(run.valkeyInput).toBe(read(CLEAR_CACHES_PATH));
    expect(run.calls).toContain(
      "docker compose exec -T -e RESTORE_VALKEY_DB=0 valkey sh -s",
    );
    expect(indexOf(run, / valkey sh -s$/)).toBeGreaterThan(
      indexOf(run, / RENAME TO /),
    );
    expect(run.stdout).toContain("Cleared 3 cached permission sets.");

    const otherDatabase = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["VALKEY_DB=", "REDIS_DB=2"],
    });

    expect(otherDatabase.calls).toContain(
      "docker compose exec -T -e RESTORE_VALKEY_DB=2 valkey sh -s",
    );

    const down = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_VALKEY: "fail" },
      extraConfig: ["VALKEY_HOST=valkey"],
    });

    expect(down.status).toBe(0);
    expect(down.stdout).toContain(
      "Valkey did not answer, so the cached permissions were not cleared. They expire on their own within a day.",
    );

    // What a new install has: OneUptime itself, and no Valkey.
    const without = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_VALKEY: "fail" },
      extraConfig: ["VALKEY_HOST="],
    });

    expect(without.status).toBe(0);
    expect(without.stdout).toContain(
      "OneUptime runs without Valkey here, so the permissions it cached ended when it stopped.",
    );
    expect(without.stdout).not.toContain("Valkey did not answer");

    const elsewhere = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["VALKEY_HOST=valkey.internal.example.com"],
    });

    expect(elsewhere.status).toBe(0);
    expect(elsewhere.valkeyInput).toBeUndefined();
    expect(elsewhere.stdout).toContain(
      "Valkey is at valkey.internal.example.com, not in this Docker Compose, so the cached permissions were not cleared.",
    );
  });

  test("an option it does not take, or a database name it cannot quote, stops it before anything runs", () => {
    const option = runScript(RESTORE_PATH, {
      input: "y\n",
      args: ["--force"],
    });

    expect(option.status).toBe(1);
    expect(option.stderr).toContain(
      "Restore aborted: restore.sh does not take --force.",
    );
    expect(option.databaseCommand).toBe("");

    const name = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: ["DATABASE_RESTORE_NAME=oneuptime db"],
    });

    expect(name.status).toBe(1);
    expect(name.stderr).toContain(
      'Restore aborted: DATABASE_RESTORE_NAME is "oneuptime db".',
    );
    expect(name.databaseCommand).toBe("");
  });
});

/*
 * What restore.sh runs in the Valkey container to clear the permissions
 * OneUptime cached (#12896), with valkey-cli stubbed: Valkey holds the keys
 * given, and the stub records what it was told to unlink.
 */
function clearCaches(keys, env) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-caches-"));

  try {
    const keysFile = path.join(directory, "keys");
    const unlinked = path.join(directory, "unlinked");
    const seen = path.join(directory, "seen");
    fs.writeFileSync(keysFile, keys.map((key) => `${key}\n`).join(""));
    fs.mkdirSync(path.join(directory, "bin"));
    fs.writeFileSync(
      path.join(directory, "bin", "valkey-cli"),
      [
        "#!/bin/bash",
        `printf '%s|%s\\n' "\${REDISCLI_AUTH:-}" "$2" >> ${JSON.stringify(seen)}`,
        'if [ "$1" = "-n" ]; then shift 2; fi',
        'case "$1" in',
        '  PING) if [ -n "${STUB_VALKEY_DOWN:-}" ]; then echo "Could not connect to Valkey" >&2; exit 1; fi; echo PONG ;;',
        '  --scan) prefix="${3%\\*}"; while IFS= read -r key; do case "$key" in "$prefix"*) printf "%s\\n" "$key" ;; esac; done < ' +
          JSON.stringify(keysFile) +
          " ;;",
        `  UNLINK) shift; printf '%s\\n' "$@" >> ${JSON.stringify(unlinked)}; echo "$#" ;;`,
        "esac",
      ].join("\n"),
      { mode: 0o755 },
    );

    const result = spawnSync("sh", [CLEAR_CACHES_PATH], {
      encoding: "utf8",
      env: Object.assign(
        {},
        process.env,
        { PATH: `${path.join(directory, "bin")}:${process.env.PATH}` },
        env || {},
      ),
    });

    return {
      status: result.status,
      stdout: result.stdout || "",
      stderr: result.stderr || "",
      unlinked: fs.existsSync(unlinked)
        ? fs.readFileSync(unlinked, "utf8").split("\n").slice(0, -1)
        : [],
      seen: fs.existsSync(seen)
        ? fs.readFileSync(seen, "utf8").split("\n").slice(0, -1)
        : [],
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

describe("Scripts/Install/ClearPermissionCaches.sh (#12896)", () => {
  const USER = "550e8400-e29b-41d4-a716-446655440000";
  const PROJECT = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

  test("it deletes each user's cached permission sets and nothing else, and says how many", () => {
    const run = clearCaches(
      [
        `user-${USER}`,
        `project-permissions-${USER}:${PROJECT}`,
        `user-last-active-${USER}`,
        `user-${USER}-extra`,
        "bull:telemetry:1",
        "session-abc",
        // Never split into two keys, one of them a real one.
        `project-permissions-x user-${USER}`,
      ],
      { VALKEY_PASSWORD: "valkey secret", RESTORE_VALKEY_DB: "2" },
    );

    expect(run.status).toBe(0);
    expect(run.unlinked.sort()).toEqual(
      [`project-permissions-${USER}:${PROJECT}`, `user-${USER}`].sort(),
    );
    expect(run.stdout.trim()).toBe("2");
    // As the Valkey service's health check signs in: REDISCLI_AUTH, never -a.
    expect(new Set(run.seen)).toEqual(new Set(["valkey secret|2"]));
  });

  test("it deletes them 500 at a time, and adds up what each batch deleted", () => {
    const keys = Array.from({ length: 1200 }, (_, index) => {
      return `project-permissions-${USER}:${String(index).padStart(12, "0")}`;
    });
    const run = clearCaches(keys, { RESTORE_VALKEY_DB: "0" });

    expect(run.status).toBe(0);
    expect(run.unlinked).toHaveLength(1200);
    expect(run.stdout.trim()).toBe("1200");
  });

  test("Valkey that does not answer is an error, and nothing is deleted", () => {
    const run = clearCaches([`user-${USER}`], { STUB_VALKEY_DOWN: "1" });

    expect(run.status).not.toBe(0);
    expect(run.stderr).toContain("Valkey did not answer PING.");
    expect(run.unlinked).toEqual([]);
  });

  test("it clears the permission cache prefixes used by the server and Rust restore", () => {
    const permissions = read(
      path.join(
        REPO_ROOT,
        "rust/crates/ou-base-api/src/pg_auth/permissions.rs",
      ),
    );
    const restoreRs = [
      read(path.join(REPO_ROOT, "rust/crates/ou-ops/src/restore/mod.rs")),
      read(path.join(REPO_ROOT, "rust/crates/ou-ops/src/restore/steps.rs")),
    ].join("\n");
    const script = read(CLEAR_CACHES_PATH);
    const global = /format!\("([a-z-]+)-\{user_id\}"\)/.exec(permissions)[1];
    const project = /format!\("([a-z-]+)-\{user_id\}:\{project_id\}"\)/.exec(
      permissions,
    )[1];

    expect(script).toContain(`--pattern '${global}-*'`);
    expect(script).toContain(`--pattern '${project}-*'`);
    expect(restoreRs).toContain(`--pattern '${global}-*'`);
    expect(restoreRs).toContain(`--pattern '${project}-*'`);
  });
});

/**
 * restore.sh checks ENCRYPTION_SECRET against the backup before it asks, so
 * before anything is stopped or changed (#12874). pg_restore, with no
 * database to connect to, writes the data of the backup's key check, and of
 * a few small tables with credentials, to its standard output;
 * Scripts/Install/EncryptionKeyCheck.js decrypts it with ENCRYPTION_SECRET
 * and answers 0 (it is the key), 3 (it is not) or anything else (it cannot
 * tell). Here `node` is the stub, and STUB_NODE_EXIT is its answer:
 * Tests/Ops/EncryptionKeyCheck.test.js runs the real one.
 */
describe("restore.sh checks ENCRYPTION_SECRET before it asks (#12874)", () => {
  const keyCheck = require("../../Scripts/Install/EncryptionKeyCheck");
  const KEY_EXTRACT = /\/usr\/bin\/pg_restore --data-only\b/;
  const REMINDER =
    "Reminder: verify ENCRYPTION_SECRET in config.env matches the installation that created this backup.";
  const CHECK_IT =
    "Check that ENCRYPTION_SECRET in config.env is the one of the installation that made the backup.";

  // Where in a run's calls the first one matching `pattern` is, or -1.
  const indexOf = (run, pattern) => {
    return run.calls.findIndex((call) => {
      return pattern.test(call);
    });
  };

  test("reads only the data of the key check and the sample tables, from the backup, with no database to connect to; the right key restores and says so", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });
    const extract = run.calls[indexOf(run, KEY_EXTRACT)];

    expect(extract).toContain(`${CONTAINER_DATA_DIR}/db-31.backup`);
    expect(extract).toContain(" --file=- ");
    expect(extract).not.toContain("--dbname");
    expect(extract).not.toContain("--clean");
    expect(
      run.databaseArguments
        .filter((argument) => {
          return argument.startsWith("--table=");
        })
        .map((argument) => {
          return argument.slice("--table=".length);
        }),
    ).toEqual([
      keyCheck.KEY_CHECK_TABLE,
      keyCheck.PENDING_REHASH_TABLE,
      ...keyCheck.SAMPLE_TABLES,
    ]);
    expect(run.nodeArguments).toEqual([
      "./Scripts/Install/EncryptionKeyCheck.js",
    ]);
    // Asked before anything changes.
    expect(indexOf(run, KEY_EXTRACT)).toBeLessThan(
      run.calls.indexOf(changesMade(run)[0]),
    );
    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "ENCRYPTION_SECRET in config.env is this backup's key.",
    );
    expect(run.stdout).not.toContain(REMINDER);
    expect(run.stdout).not.toContain(CHECK_IT);
  });

  /*
   * The whole way, with the stub's pg_restore as strict as the real one:
   * what it writes of the dump is read with the key in config.env. A key
   * check that got nothing to read let every key through (#20972).
   */
  test.each([
    ["the key it was made with", "its-own-key", 0],
    ["another key", "another-key", 3],
  ])(
    "a backup's own key check is read before it asks: %s",
    (_name, secret, status) => {
      const check = encrypt(keyCheck.ENCRYPTION_KEY_CHECK_TEXT, "its-own-key");
      const run = runScript(RESTORE_PATH, {
        input: "y\n",
        extraConfig: [`ENCRYPTION_SECRET=${secret}`],
        env: {
          STUB_DUMP_DATA: `COPY public."${keyCheck.KEY_CHECK_TABLE}" (_id, "keyCheck") FROM stdin;\n1\t${check}\n\\.\n`,
        },
      });

      expect(run.status).toBe(status);
      expect(run.stdout).not.toContain("Could not tell whether");

      if (status === 0) {
        expect(run.stdout).toContain(
          "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
        );
        expect(run.stdout).toContain("Restore Completed");
      } else {
        expect(run.stderr).toContain(
          "Restore stopped, and nothing was changed: ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with.",
        );
        expect(changesMade(run)).toEqual([]);
      }
    },
  );

  test("a backup ENCRYPTION_SECRET is not the key of: stopped with exit code 3 before it asks, nothing changed, naming the value to set", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_NODE_EXIT: "3" },
    });

    expect(run.status).toBe(3);
    expect(changesMade(run)).toEqual([]);
    expect(run.stdout).not.toContain("Starting restore");
    expect(run.stdout).not.toContain("Restore Completed");
    expect(run.stderr).toContain(
      "Restore stopped, and nothing was changed: ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with.",
    );
    expect(run.stderr).toContain(
      "Set ENCRYPTION_SECRET in config.env to the value it had on the installation that made this backup (your config.env backup, or your secret store), then run npm run restore again.",
    );
    expect(run.stderr).toContain(
      "To restore anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env.",
    );
  });

  /*
   * A backup made during a rotation of ENCRYPTION_SECRET, onto a config.env
   * with only one of its two keys (#13025): stopped as a wrong key is, with
   * what to set instead - never ENCRYPTION_SECRET alone to the old key,
   * which reads what the rotation encrypted again as empty.
   */
  test("a backup made during a rotation, and config.env without both of its keys: stopped with exit code 3 before it asks, naming both keys", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_NODE_EXIT: String(keyCheck.EXIT_NEEDS_BOTH_KEYS) },
    });

    expect(run.status).toBe(3);
    expect(changesMade(run)).toEqual([]);
    expect(run.stdout).not.toContain("Starting restore");
    expect(run.stderr).toContain(
      "Restore stopped, and nothing was changed: this backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold both of its keys.",
    );
    expect(run.stderr).toContain(
      "Set ENCRYPTION_SECRET in config.env to the key that rotation went to, and ENCRYPTION_SECRET_PREVIOUS to the key it replaced, as the installation that made this backup had them (your config.env backup, or your secret store), then run npm run restore again. To restore anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env.",
    );
    expect(run.stderr).not.toContain(
      "is not the key this backup was encrypted with",
    );

    const allowed = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_NODE_EXIT: String(keyCheck.EXIT_NEEDS_BOTH_KEYS) },
      extraConfig: ["ALLOW_ENCRYPTION_SECRET_MISMATCH=true"],
    });

    expect(allowed.status).toBe(0);
    expect(allowed.stdout).toContain(
      "This backup was made during a rotation of ENCRYPTION_SECRET, config.env does not hold both of its keys, and ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway.",
    );
    expect(allowed.stdout).toContain("Restore Completed");
    expect(allowed.stdout).toContain(REMINDER);
  });

  test("restored with ENCRYPTION_SECRET_PREVIOUS in config.env, it ends saying both keys read the backup, and to keep the previous one (#13025)", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: [
        "ENCRYPTION_SECRET=new-key",
        "ENCRYPTION_SECRET_PREVIOUS=old-key",
      ],
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "ENCRYPTION_SECRET and ENCRYPTION_SECRET_PREVIOUS in config.env read this backup. Run npm run rotate-encryption-secret -- --apply to encrypt again with ENCRYPTION_SECRET what it holds under ENCRYPTION_SECRET_PREVIOUS, and keep ENCRYPTION_SECRET_PREVIOUS until it lists nothing left to hash again.",
    );
    expect(run.stdout).not.toContain(
      "ENCRYPTION_SECRET in config.env is this backup's key.",
    );

    // The same key twice is no previous key, as OneUptime reads it.
    const same = runScript(RESTORE_PATH, {
      input: "y\n",
      extraConfig: [
        "ENCRYPTION_SECRET=new-key",
        "ENCRYPTION_SECRET_PREVIOUS=new-key",
      ],
    });

    expect(same.stdout).toContain(
      "ENCRYPTION_SECRET in config.env is this backup's key.",
    );

    /*
     * Going back, the release that made the backup reads it, which may be
     * one from before ENCRYPTION_SECRET_PREVIOUS: the check is told, and
     * the end names no command of this release.
     */
    const rollback = runScript(RESTORE_PATH, {
      input: "y\n",
      args: ["--rollback"],
      env: { STUB_APP_VERSION: "18.3.0" },
      extraConfig: [
        "ENCRYPTION_SECRET=new-key",
        "ENCRYPTION_SECRET_PREVIOUS=old-key",
      ],
    });

    expect(rollback.status).toBe(0);
    expect(rollback.nodeArguments).toEqual([
      "./Scripts/Install/EncryptionKeyCheck.js",
      "--rollback",
    ]);
    expect(rollback.stdout).toContain(
      "The keys in config.env read this backup, as its key check said before the restore.",
    );
    expect(rollback.stdout).not.toContain("npm run rotate-encryption-secret");
    expect(same.stdout).not.toContain(
      "ENCRYPTION_SECRET_PREVIOUS in config.env",
    );
  });

  test("ALLOW_ENCRYPTION_SECRET_MISMATCH=true in config.env restores anyway, and says what that means", () => {
    const run = runScript(RESTORE_PATH, {
      input: "y\n",
      env: { STUB_NODE_EXIT: "3" },
      extraConfig: ["ALLOW_ENCRYPTION_SECRET_MISMATCH=true"],
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(
      "ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with, and ALLOW_ENCRYPTION_SECRET_MISMATCH is true: restoring anyway.",
    );
    expect(indexOf(run, RESTORE_INTO)).toBeGreaterThan(-1);
    expect(run.stdout).toContain("Restore Completed");
    expect(run.stdout).toContain(CHECK_IT);
    expect(run.stdout).toContain(REMINDER);
  });

  test.each([
    [
      "a backup it cannot tell about",
      { env: { STUB_NODE_EXIT: "2" } },
      "Could not tell whether ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: make sure it is, or the restored credentials cannot be read.",
    ],
    [
      "a server without Node.js",
      { withoutNode: true },
      "Node.js is not installed on this server, so this backup's ENCRYPTION_SECRET was not checked.",
    ],
  ])("%s: restores, saying so, with the reminder", (_name, options, said) => {
    const run = runScript(RESTORE_PATH, { input: "y\n", ...options });

    expect(run.status).toBe(0);
    expect(run.stdout).toContain(said);
    expect(indexOf(run, RESTORE_INTO)).toBeGreaterThan(-1);
    expect(run.stdout).toContain("Restore Completed");
    expect(run.stdout).toContain(CHECK_IT);
    expect(run.stdout).toContain(REMINDER);
  });

  test("a backup that is not there is refused before its key is asked; a declined restore was asked, and changed nothing", () => {
    const missing = runScript(RESTORE_PATH, {
      input: "y\n",
      skipDumpFixture: true,
      extraConfig: ["DATABASE_RESTORE_FILENAME=db-05.backup"],
    });

    expect(missing.status).toBe(1);
    expect(missing.nodeArguments).toEqual([]);
    expect(indexOf(missing, KEY_EXTRACT)).toBe(-1);

    const declined = runScript(RESTORE_PATH, { input: "n\n" });

    expect(declined.status).toBe(1);
    expect(declined.nodeArguments).toEqual([
      "./Scripts/Install/EncryptionKeyCheck.js",
    ]);
    expect(changesMade(declined)).toEqual([]);
  });
});
