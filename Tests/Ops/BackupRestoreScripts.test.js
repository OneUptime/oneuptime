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
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { execFileSync, spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const BACKUP_PATH = path.join(REPO_ROOT, "backup.sh");
const RESTORE_PATH = path.join(REPO_ROOT, "restore.sh");
const DUMPS_LIBRARY_PATH = path.join(
  REPO_ROOT,
  "Scripts",
  "Install",
  "BackupDumps.sh",
);
const CONFIG_EXAMPLE_PATH = path.join(REPO_ROOT, "config.example.env");

const CONTAINER_DATA_DIR = "/var/lib/postgresql/data";

/*
 * A dump's name (#12903): db-<when it started, in UTC>Z-v<the OneUptime that
 * made it>.backup.
 */
const DATED_DUMP_NAME =
  /^db-(\d{4})-(\d{2})-(\d{2})T(\d{2})(\d{2})Z-v([0-9A-Za-z][0-9A-Za-z._+-]*)\.backup$/;

/** The name backup.sh gives a dump made at `date` by OneUptime `version`. */
function dumpName(date, version) {
  const stamp = date.toISOString();
  return `db-${stamp.slice(0, 10)}T${stamp.slice(11, 13)}${stamp.slice(14, 16)}Z-v${version || "unknown"}.backup`;
}

/** Noon, UTC, `days` days before today's date in UTC. */
function daysAgo(days) {
  const today = new Date();
  return new Date(
    Date.UTC(
      today.getUTCFullYear(),
      today.getUTCMonth(),
      today.getUTCDate() - days,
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
    // Passing them here would be a silent no-op and would hide the fact that the
    // restore is the place that has to drop objects. See restore.sh.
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
  test("uses pg_restore, not psql", () => {
    expect(restoreCode).toMatch(/pg_restore/);
    expect(restoreCode).not.toMatch(/\bpsql\b/);
  });

  test("passes --clean --if-exists, since pg_dump can no longer carry --clean", () => {
    expect(restoreCode).toMatch(/pg_restore[^\n]*--clean\b/);
    expect(restoreCode).toMatch(/pg_restore[^\n]*--if-exists\b/);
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
 * STUB_DF_AVAILABLE_KB the room `df` says the folder has (#12903).
 *
 * The scripts source Scripts/Install/BackupDumps.sh, so the copy has it too.
 * `files` writes files into the copy before it runs - a path under it, and
 * the file's contents, or { content, mtime } - `extraConfig` adds lines to
 * the config.env below, and `backups` lists what the Backups folder holds
 * after it ran.
 *
 * @param {string} scriptPath
 * @param {{input?: string, env?: object, config?: Array<string>, args?: Array<string>, withoutNode?: boolean, skipDumpFixture?: boolean, createDumpAt?: string, files?: object, extraConfig?: Array<string>}} [options]
 */
function runScript(scriptPath, options) {
  const settings = options || {};
  const script = path.basename(scriptPath);
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-script-"));

  try {
    fs.copyFileSync(scriptPath, path.join(directory, script));
    fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
      recursive: true,
    });
    for (const file of ["WithConfig.sh", "BackupDumps.sh"]) {
      fs.copyFileSync(
        path.join(REPO_ROOT, "Scripts", "Install", file),
        path.join(directory, "Scripts", "Install", file),
      );
    }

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

    // Puts a `command` on PATH that appends its arguments to a log, runs
    // `then` (bash), and returns a reader for that log ("" when the command
    // never ran).
    const stub = (command, then) => {
      const log = path.join(directory, `${command}.log`);
      // Each argument on its own, NUL-ended, to tell one argument from two.
      const argumentsLog = path.join(directory, `${command}.arguments`);
      const pgPasswordLog = path.join(directory, `${command}.pgpassword`);
      fs.writeFileSync(
        path.join(binDirectory, command),
        `#!/bin/bash\nprintf '%s\\n' "$*" >> ${JSON.stringify(log)}\nprintf '%s\\0' "$@" >> ${JSON.stringify(argumentsLog)}\nprintf '%s' "\${PGPASSWORD:-}" > ${JSON.stringify(pgPasswordLog)}\n${then || ""}\n`,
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

    /*
     * `docker run ... pg_dump --file=...` writes the dump into the
     * mounted folder, as the container would, unless STUB_DUMP says it
     * fails ("fail") or writes nothing ("empty").
     * `docker run ... pg_restore ...` exits 2 when STUB_RESTORE="fail".
     * `docker compose exec ... clickhouse-client ...` answers SHOW TABLES /
     * SHOW CREATE TABLE / SELECT for ClickHouse backup/restore tests;
     * STUB_CH_EXPORT="fail" makes the export's SHOW TABLES fail (exit 4) and
     * STUB_CH_NATIVE="fail" the native BACKUP DATABASE (exit 3).
     */
    const dockerLog = stub(
      "docker",
      [
        'if [ "$1" = "compose" ]; then',
        '  case "$*" in',
        '    *"BACKUP DATABASE"*) if [ "${STUB_CH_NATIVE:-ok}" = "fail" ]; then exit 3; fi; printf "id\\tBACKUP_CREATED\\n" ;;',
        '    *"SHOW TABLES"*) if [ "${STUB_CH_EXPORT:-ok}" = "fail" ]; then exit 4; fi; printf "LogItem\\n" ;;',
        '    *"SHOW CREATE TABLE"*) printf "CREATE TABLE LogItem (id String) ENGINE = MergeTree ORDER BY id\\n" ;;',
        '    *"FORMAT Native"*) printf "NATIVE_DATA" ;;',
        '    *"printenv APP_VERSION"*) if [ -z "${STUB_APP_VERSION:-}" ]; then exit 1; fi; printf "%s\\n" "$STUB_APP_VERSION" ;;',
        "  esac",
        "  exit 0",
        "fi",
        'volume=""; file=""; is_restore=0',
        'for argument in "$@"; do',
        '  case "$argument" in',
        '    --volume=*) volume="${argument#--volume=}"; volume="${volume%%:/var/lib/postgresql/data}" ;;',
        '    --file=*) file="${argument#--file=}" ;;',
        "    */pg_restore|pg_restore) is_restore=1 ;;",
        "  esac",
        "done",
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
    // The report to the server (#7026), which exits STUB_NODE_EXIT.
    const nodeLog = stub("node", 'exit "${STUB_NODE_EXIT:-0}"');
    // The room the backup folder has (#12903): STUB_DF_AVAILABLE_KB, else the real df's answer.
    const realDf = spawnSync("bash", ["--norc", "-c", "command -v df"], {
      encoding: "utf8",
    }).stdout.trim();
    stub(
      "df",
      [
        'if [ -n "${STUB_DF_AVAILABLE_KB:-}" ]; then',
        "  printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n'",
        "  printf '/dev/stub 104857600 0 %s 1%% /\\n' \"$STUB_DF_AVAILABLE_KB\"",
        "  exit 0",
        "fi",
        `exec ${JSON.stringify(realDf)} "$@"`,
      ].join("\n"),
    );

    /*
     * A server without Node.js: PATH holds the stubs but node, and what the
     * scripts and WithConfig.sh run besides their shells' own commands.
     */
    let pathValue = `${binDirectory}:${process.env.PATH}`;

    if (settings.withoutNode) {
      fs.rmSync(path.join(binDirectory, "node"));

      for (const command of [
        "bash",
        "sh",
        "mkdir",
        "date",
        // Scripts/Install/BackupDumps.sh's (#12903).
        "awk",
        "sort",
        "wc",
        "tr",
        "sed",
        "mv",
        "rm",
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

    const result = spawnSync("bash", [script, ...(settings.args || [])], {
      cwd: directory,
      encoding: "utf8",
      input: settings.input === undefined ? "" : settings.input,
      env: Object.assign(
        {},
        process.env,
        { PATH: pathValue },
        settings.env || {},
      ),
    });

    const backupsFolder = path.join(directory, "Backups");

    return {
      status: result.status,
      stdout: result.stdout || "",
      stderr: result.stderr || "",
      directory: directory,
      databaseCommand: dockerLog.log(),
      databaseArguments: dockerLog.arguments(),
      pgPassword: dockerLog.pgPassword(),
      sudoCommand: sudoLog.log(),
      gitCommand: gitLog.log(),
      nodeArguments: nodeLog.arguments(),
      backups: fs.existsSync(backupsFolder)
        ? fs.readdirSync(backupsFolder).sort()
        : [],
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

/**
 * restore.sh gained `pg_restore --clean --if-exists`, which is a real change in
 * blast radius: it DROPs every object in the dump from the target database
 * before recreating it. Previously the restore ran without --clean, so aiming it
 * at a populated or wrong database failed noisily on the pre-existing objects
 * and destroyed nothing. --clean is correct now (pg_dump ignores --clean for the
 * archive format backup.sh writes, so the drop has to happen at restore time),
 * so the guard is a confirmation prompt rather than dropping the flag.
 */
describe("restore.sh will not silently drop a database", () => {
  test("warns that the restore is destructive and names the target database", () => {
    const run = runScript(RESTORE_PATH, { input: "n\n" });
    expect(run.stdout).toMatch(/DESTRUCTIVE/);
    expect(run.stdout).toMatch(/--clean --if-exists/);
    expect(run.stdout).toContain("oneuptimedb");
  });

  test("declining aborts before the database is touched, with a non-zero status", () => {
    const run = runScript(RESTORE_PATH, { input: "n\n" });
    expect(run.databaseCommand).toBe("");
    expect(run.status).not.toBe(0);
  });

  test("a non-interactive run (EOF on stdin) aborts instead of restoring", () => {
    // The dangerous failure mode for a cron or CI caller: a prompt that reads
    // EOF as "yes" would wipe the database unattended, and one that aborted with
    // status 0 would make a no-op restore look like a success.
    const run = runScript(RESTORE_PATH, { input: "" });
    expect(run.databaseCommand).toBe("");
    expect(run.status).not.toBe(0);
  });

  test("confirming runs pg_restore --clean --if-exists against the configured dump", () => {
    const run = runScript(RESTORE_PATH, { input: "y\n" });
    expect(run.databaseCommand).toMatch(/pg_restore\b[^\n]*--clean\b/);
    expect(run.databaseCommand).toMatch(/pg_restore\b[^\n]*--if-exists\b/);
    expect(run.databaseCommand).toContain("db-31.backup");
    expect(run.status).toBe(0);
  });

  test("DATABASE_RESTORE_ASSUME_YES=1 skips the prompt for unattended restores", () => {
    const run = runScript(RESTORE_PATH, {
      input: "",
      env: { DATABASE_RESTORE_ASSUME_YES: "1" },
    });
    expect(run.databaseCommand).toMatch(/pg_restore\b/);
    expect(run.status).toBe(0);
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
      'exec sh ./Scripts/Install/WithConfig.sh bash "$0" "$@"',
    );
  });
});

describe("shell syntax", () => {
  test.each([
    ["backup.sh", BACKUP_PATH],
    ["restore.sh", RESTORE_PATH],
    ["Scripts/Install/BackupDumps.sh", DUMPS_LIBRARY_PATH],
  ])("%s parses under bash -n", (_name, filePath) => {
    const result = spawnSync("bash", ["-n", filePath], { encoding: "utf8" });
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
    ["backup.sh", BACKUP_PATH],
    ["restore.sh", RESTORE_PATH],
    ["Scripts/Install/BackupDumps.sh", DUMPS_LIBRARY_PATH],
  ])("%s has no shellcheck errors", (_name, filePath) => {
    // Severity "error" only: these scripts predate shellcheck and are full of
    // pre-existing style/info warnings (SC2046 word splitting on $(pwd), etc.)
    // that are out of scope here.
    const result = spawnSync(
      "shellcheck",
      ["--severity=error", "--shell=bash", filePath],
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
    expect(run.nodeArguments).toHaveLength(4);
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
      'node ./Scripts/Install/BackupScriptRun.js "$BACKUP_STATUS" "$BACKUP_FOLDER/$BACKUP_FILE_NAME" --clickhouse="$CLICKHOUSE_OUTCOME" || true',
    );

    const reportLine = backupCode.split("\n").find((line) => {
      return line.includes("BackupScriptRun.js");
    });

    expect(reportLine).not.toMatch(/SECRET|PASSWORD|clusterkey/i);
  });
});

describe("backup.sh and restore.sh P0 self-hosting fixes (#11687)", () => {
  test("pins postgres:15 (matching docker-compose.base.yml) and never invokes sudo", () => {
    expect(backupCode).toContain("postgres:15");
    expect(backupCode).not.toContain("postgres:latest");
    expect(backupCode).not.toMatch(/\bsudo\b/);

    expect(restoreCode).toContain("postgres:15");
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
    expect(run.stderr).toContain("Restore failed: pg_restore exited with 2");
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

    // Uses native BACKUP DATABASE SQL instead of streaming SELECT * over stdout.
    expect(run.databaseCommand).toMatch(
      /BACKUP DATABASE `oneuptime` TO S3\('https:\/\/my-bucket\.s3\.amazonaws\.com\/oneuptime\/ch-\d{2}', 'AKIA_TEST_KEY', 'SUPER_SECRET_S3_KEY'\)/,
    );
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
    expect(run.databaseCommand).toMatch(
      /BACKUP DATABASE `oneuptime` TO Disk\('backups', 'oneuptime-\d{8}T\d{6}Z'\)/,
    );
  });

  test("--clickhouse-native-backup=<destination> accepts inline destination argument", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup=Disk('backups', 'manual')"],
      config: [...baseConfig, ""],
    });

    expect(run.status).toBe(0);
    expect(run.databaseCommand).toContain(
      "BACKUP DATABASE `oneuptime` TO Disk('backups', 'manual')",
    );
  });

  test("--clickhouse-native-backup fails non-zero when CLICKHOUSE_BACKUP_DESTINATION is missing", () => {
    const run = runScript(BACKUP_PATH, {
      args: ["--clickhouse-native-backup"],
      config: [...baseConfig, ""],
    });

    expect(run.status).toBe(1);
    expect(run.stderr).toContain("CLICKHOUSE_BACKUP_DESTINATION is not set");
    expect(run.databaseCommand).not.toContain("BACKUP DATABASE");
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
    expect(run.databaseCommand).not.toContain("BACKUP DATABASE");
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

    // Declined: it said all this, asked, and restored nothing.
    expect(run.status).toBe(1);
    expect(run.databaseArguments.join(" ")).not.toMatch(
      /pg_restore\b(?!.*--list)/,
    );
    expect(summaryLine(run.stdout, "Dump file")).toMatch(
      new RegExp(`/Backups/${newest.replace(/\./g, "\\.")}$`),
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
        new RegExp(`^${newest.replace(/\./g, "\\.")} is newer: `),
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
