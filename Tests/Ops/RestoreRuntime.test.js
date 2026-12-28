"use strict";

/**
 * restore.sh against a real PostgreSQL (#12896).
 *
 * restore.sh used to run pg_restore --clean --if-exists into the live
 * database. --clean drops only what the dump holds, so once a newer release
 * had added a table with foreign keys to the dump's tables, those tables were
 * not dropped, pg_restore carried on past its errors, and the database became
 * a mix of two points in time. It now restores into a new database, brings
 * that up to the installed release, and switches OneUptime to it.
 *
 * Here backup.sh dumps a database of "release N" from a throwaway postgres:15
 * container; then "release N+1" adds a table with foreign keys to it, and the
 * data changes. restore.sh must give back exactly what was dumped, with N+1's
 * table made again, empty, by N+1's migration, and keep the database it
 * replaced, untouched, beside it. A damaged backup, a migration that fails,
 * a user that may not create databases and one that may not rename the
 * database (it does not own it) must each leave the database as it was.
 *
 * And a key in config.env that the dump's own key check does not decrypt with
 * must stop it before anything changes (#20972).
 *
 * What restore.sh asks of Docker Compose - which services run, stopping and
 * starting them, npm run migrate in the app's image, Valkey - is stubbed:
 * `docker compose` answers as a running stack would, and its npm run migrate
 * runs N+1's migration with psql against the database restore.sh names.
 * Everything restore.sh runs against PostgreSQL is real.
 *
 * Needs Docker, and pulls postgres:15. Ops Config Test runs it with
 * RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1; without it the suite is skipped.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { copyBackupScriptFiles } = require("./Utils/BackupScriptFiles");
const { encrypt } = require("./Utils/StoredCredential");
const {
  ENCRYPTION_KEY_CHECK_TEXT,
} = require("../../Scripts/Install/EncryptionKeyCheck");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeRuntime = RUN ? describe : describe.skip;

const POSTGRES_IMAGE = "postgres:15";
const DATABASE = "oneuptimedb";
const VERSION = "18.3.0";
const ENCRYPTION_SECRET = "the-key-of-this-installation";

jest.setTimeout(10 * 60 * 1000);

function docker(args, options) {
  const result = spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    timeout: 5 * 60 * 1000,
    ...(options || {}),
  });

  return {
    status: result.status,
    stdout: result.stdout || "",
    stderr: result.stderr || "",
    output: `${result.stdout || ""}${result.stderr || ""}`,
  };
}

function mustDocker(args, options) {
  const result = docker(args, options);

  if (result.status !== 0) {
    throw new Error(`docker ${args.join(" ")} failed: ${result.output}`);
  }

  return result;
}

/*
 * Release N's tables: a project, its users, who is in which project, and
 * enough of a project's log that its rows make up most of a dump - so a
 * dump cut short is cut in its rows, after the list of what it holds.
 */
const RELEASE_N = `
CREATE TABLE "Project" (
  "_id" uuid PRIMARY KEY,
  "name" text NOT NULL,
  "createdAt" timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE "User" (
  "_id" uuid PRIMARY KEY,
  "email" text NOT NULL UNIQUE
);
CREATE TABLE "TeamMember" (
  "_id" serial PRIMARY KEY,
  "projectId" uuid NOT NULL REFERENCES "Project" ("_id") ON DELETE CASCADE,
  "userId" uuid NOT NULL REFERENCES "User" ("_id") ON DELETE CASCADE
);
CREATE INDEX "TeamMember_projectId" ON "TeamMember" ("projectId");
CREATE TABLE "Log" (
  "id" serial PRIMARY KEY,
  "projectId" uuid NOT NULL REFERENCES "Project" ("_id") ON DELETE CASCADE,
  "body" text NOT NULL
);
CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text NOT NULL);
INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck") VALUES
  ('00000000-0000-0000-0000-000000000000', '${encrypt(ENCRYPTION_KEY_CHECK_TEXT, ENCRYPTION_SECRET)}');
CREATE TABLE "migrations" ("id" serial PRIMARY KEY, "name" text NOT NULL);
INSERT INTO "migrations" ("name") VALUES ('ReleaseN');
INSERT INTO "Project" ("_id", "name") VALUES
  ('11111111-1111-4111-8111-111111111111', 'Production'),
  ('22222222-2222-4222-8222-222222222222', 'Staging');
INSERT INTO "User" ("_id", "email") VALUES
  ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'ada@example.com'),
  ('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', 'grace@example.com');
INSERT INTO "TeamMember" ("projectId", "userId") VALUES
  ('11111111-1111-4111-8111-111111111111', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'),
  ('11111111-1111-4111-8111-111111111111', 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'),
  ('22222222-2222-4222-8222-222222222222', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa');
INSERT INTO "Log" ("projectId", "body")
  SELECT '11111111-1111-4111-8111-111111111111', md5(i::text) || md5((i * 7)::text)
  FROM generate_series(1, 20000) AS i;
`;

// Release N+1's migration: a table with foreign keys to release N's.
const RELEASE_N_PLUS_1_MIGRATION = `
CREATE TABLE "Workflow" (
  "_id" uuid PRIMARY KEY,
  "projectId" uuid NOT NULL REFERENCES "Project" ("_id") ON DELETE CASCADE,
  "createdByUserId" uuid REFERENCES "User" ("_id") ON DELETE SET NULL
);
INSERT INTO "migrations" ("name") VALUES ('ReleaseNPlus1');
`;

// What happened on N+1 after the backup: a workflow, a new project, a rename, a member and logs gone.
const CHANGES_AFTER_THE_BACKUP = `
DELETE FROM "Log" WHERE "id" % 10 = 0;
INSERT INTO "Workflow" ("_id", "projectId", "createdByUserId") VALUES
  ('cccccccc-cccc-4ccc-8ccc-cccccccccccc', '11111111-1111-4111-8111-111111111111', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa');
INSERT INTO "Project" ("_id", "name") VALUES ('33333333-3333-4333-8333-333333333333', 'Created after the backup');
UPDATE "Project" SET "name" = 'Renamed after the backup' WHERE "_id" = '22222222-2222-4222-8222-222222222222';
DELETE FROM "TeamMember" WHERE "userId" = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
INSERT INTO "TeamMember" ("projectId", "userId") VALUES
  ('33333333-3333-4333-8333-333333333333', 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb');
`;

// Release N's tables, their rows, constraints, indexes and sequences, as one text.
const RELEASE_N_STATE = `
SELECT concat_ws(E'\\n',
  (SELECT string_agg(row_to_json(t)::text, E'\\n' ORDER BY t."_id") FROM "Project" t),
  (SELECT string_agg(row_to_json(t)::text, E'\\n' ORDER BY t."_id") FROM "User" t),
  (SELECT string_agg(row_to_json(t)::text, E'\\n' ORDER BY t."_id") FROM "TeamMember" t),
  (SELECT 'Log ' || count(*) || ' ' || md5(string_agg("id" || ' ' || "projectId" || ' ' || "body", E'\\n' ORDER BY "id")) FROM "Log"),
  (SELECT string_agg(conname || ' ' || pg_get_constraintdef(oid), E'\\n' ORDER BY conname)
     FROM pg_constraint WHERE conrelid IN ('"Project"'::regclass, '"User"'::regclass, '"TeamMember"'::regclass, '"Log"'::regclass)),
  (SELECT string_agg(indexdef, E'\\n' ORDER BY indexname)
     FROM pg_indexes WHERE schemaname = 'public' AND tablename IN ('Project', 'User', 'TeamMember', 'Log')),
  (SELECT 'TeamMember__id_seq ' || last_value FROM "TeamMember__id_seq"),
  (SELECT 'Log_id_seq ' || last_value FROM "Log_id_seq")
);
`;

describeRuntime("restore.sh against a real PostgreSQL (#12896)", () => {
  const password = crypto.randomBytes(24).toString("hex");
  const container = `oneuptime-ops-restore-${process.pid}-${crypto.randomBytes(3).toString("hex")}`;
  let directory;
  let port;
  // Release N's state as backup.sh dumped it, and the database's before each restore.
  let dumped;
  let dumpName;

  /** Runs SQL in `database` and answers its rows, as psql -At prints them. */
  function sql(database, statements) {
    return mustDocker(
      [
        "exec",
        "-i",
        container,
        "psql",
        "-U",
        "postgres",
        "-d",
        database,
        "-v",
        "ON_ERROR_STOP=1",
        "-qAt",
      ],
      { input: statements },
    ).stdout.trim();
  }

  /** The databases there are, but the server's own. */
  function databases() {
    return sql(
      "postgres",
      "SELECT string_agg(datname, ' ' ORDER BY datname) FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres';",
    ).split(" ");
  }

  function tablesOf(database) {
    return sql(
      database,
      "SELECT string_agg(tablename, ' ' ORDER BY tablename) FROM pg_tables WHERE schemaname = 'public';",
    );
  }

  /** Runs one of the scripts as npm run backup and npm run restore run them, in the copy. */
  function run(script, env, args) {
    const result = spawnSync("bash", [script, ...(args || [])], {
      cwd: directory,
      encoding: "utf8",
      input: "",
      timeout: 5 * 60 * 1000,
      env: Object.assign({}, process.env, {
        PATH: `${path.join(directory, "bin")}:${process.env.PATH}`,
        RUNTIME_POSTGRES_CONTAINER: container,
        RUNTIME_MIGRATION: RELEASE_N_PLUS_1_MIGRATION,
        RUNTIME_LOG: path.join(directory, "compose.log"),
        ...(env || {}),
      }),
    });

    return {
      status: result.status,
      stdout: result.stdout || "",
      stderr: result.stderr || "",
    };
  }

  function writeConfig(extraLines) {
    fs.writeFileSync(
      path.join(directory, "config.env"),
      [
        `DATABASE_PASSWORD=${password}`,
        `DATABASE_NAME=${DATABASE}`,
        "DATABASE_USERNAME=postgres",
        "DATABASE_BACKUP_USERNAME=postgres",
        "DATABASE_BACKUP_PASSWORD=",
        "DATABASE_BACKUP_HOST=localhost",
        `DATABASE_BACKUP_PORT=${port}`,
        `DATABASE_BACKUP_NAME=${DATABASE}`,
        "DATABASE_BACKUP_DIRECTORY=./Backups",
        "DATABASE_RESTORE_USERNAME=postgres",
        "DATABASE_RESTORE_PASSWORD=",
        "DATABASE_RESTORE_HOST=host.docker.internal",
        `DATABASE_RESTORE_PORT=${port}`,
        `DATABASE_RESTORE_NAME=${DATABASE}`,
        "DATABASE_RESTORE_DIRECTORY=./Backups",
        "DATABASE_RESTORE_FILENAME=",
        "DATABASE_RESTORE_ASSUME_YES=1",
        `ENCRYPTION_SECRET=${ENCRYPTION_SECRET}`,
        ...(extraLines || []),
        "",
      ].join("\n"),
    );
  }

  beforeAll(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-restore-"));

    for (const file of ["backup.sh", "restore.sh"]) {
      fs.copyFileSync(path.join(REPO_ROOT, file), path.join(directory, file));
    }
    // What they source and run beside them, as read from them: BackupVerify.sh (#12907) among them.
    copyBackupScriptFiles(directory);

    /*
     * `docker compose` as a running stack answers it: app and probe-1 run
     * beside the datastores, and the app runs VERSION. npm run migrate runs
     * release N+1's migration on the database it is given, unless
     * RUNTIME_MIGRATE_FAILS is set. Every other docker command is Docker's.
     */
    const realDocker = spawnSync(
      "bash",
      ["--norc", "-c", "command -v docker"],
      {
        encoding: "utf8",
      },
    ).stdout.trim();
    fs.mkdirSync(path.join(directory, "bin"));
    fs.writeFileSync(
      path.join(directory, "bin", "docker"),
      [
        "#!/bin/bash",
        'if [ "$1" = "inspect" ]; then',
        '  case "$*" in',
        `    *"Config.Env"*) printf "APP_VERSION=${VERSION}\\n" ;;`,
        `    *"Config.Labels"*) printf "${VERSION}\\n" ;;`,
        "  esac",
        "  exit 0",
        "fi",
        'if [ "$1" = "compose" ]; then',
        '  printf "%s\\n" "$*" >> "$RUNTIME_LOG"',
        '  case "$*" in',
        '    "compose ps --all --quiet app") printf "abcdef012345\\n" ;;',
        '    "compose ps "*) printf "app\\nprobe-1\\npostgres\\nvalkey\\nclickhouse\\n" ;;',
        '    *" app migrate")',
        '      database=""',
        '      for argument in "$@"; do case "$argument" in DATABASE_NAME=*) database="${argument#DATABASE_NAME=}" ;; esac; done',
        '      if [ -n "${RUNTIME_MIGRATE_FAILS:-}" ]; then echo "QueryFailedError: the migration failed" >&2; exit 1; fi',
        `      printf "%s" "$RUNTIME_MIGRATION" | ${JSON.stringify(realDocker)} exec -i "$RUNTIME_POSTGRES_CONTAINER" psql -U postgres -d "$database" -v ON_ERROR_STOP=1 -q`,
        "      exit $?",
        "      ;;",
        '    *" valkey sh -s") cat > /dev/null; printf "0\\n" ;;',
        "  esac",
        "  exit 0",
        "fi",
        `exec ${JSON.stringify(realDocker)} "$@"`,
      ].join("\n"),
      { mode: 0o755 },
    );
    // npm start, and the report backup.sh sends to OneUptime: no server here. The key check is real.
    for (const command of ["npm", "node"]) {
      fs.writeFileSync(
        path.join(directory, "bin", command),
        [
          "#!/bin/bash",
          `if [ "$1" = "./Scripts/Install/EncryptionKeyCheck.js" ]; then shift; exec ${JSON.stringify(process.execPath)} ${JSON.stringify(path.join(REPO_ROOT, "Scripts", "Install", "EncryptionKeyCheck.js"))} "$@"; fi`,
          "exit 0",
          "",
        ].join("\n"),
        {
          mode: 0o755,
        },
      );
    }

    mustDocker([
      "run",
      "-d",
      "--rm",
      "--name",
      container,
      "-e",
      `POSTGRES_PASSWORD=${password}`,
      "-p",
      "127.0.0.1::5432",
      POSTGRES_IMAGE,
    ]);

    // Ready once it answers on TCP: while initdb runs, it listens on its socket alone.
    const deadline = Date.now() + 2 * 60 * 1000;
    while (
      docker([
        "exec",
        container,
        "pg_isready",
        "-U",
        "postgres",
        "-h",
        "127.0.0.1",
      ]).status !== 0
    ) {
      if (Date.now() > deadline) {
        throw new Error(`PostgreSQL in ${container} did not start`);
      }
      spawnSync("sleep", ["1"]);
    }
    port = /:(\d+)$/m.exec(
      mustDocker(["port", container, "5432/tcp"]).stdout,
    )[1];

    writeConfig();
    sql("postgres", `CREATE DATABASE "${DATABASE}";`);
    sql(DATABASE, RELEASE_N);
  });

  afterAll(() => {
    // With its volume: --rm leaves the anonymous volume behind once rm -f removes the container first.
    docker(["rm", "-f", "-v", container]);
    if (directory) {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("a backup from before a release added a table with foreign keys restores to exactly what was dumped", () => {
    const backup = run("backup.sh");

    expect(backup.status).toBe(0);
    dumpName = fs.readdirSync(path.join(directory, "Backups")).find((file) => {
      return file.startsWith("db-") && file.endsWith(`Z-v${VERSION}.backup`);
    });
    expect(dumpName).toBeDefined();
    dumped = sql(DATABASE, RELEASE_N_STATE);

    // Release N+1, and what changed on it after the backup.
    sql(DATABASE, RELEASE_N_PLUS_1_MIGRATION);
    sql(DATABASE, CHANGES_AFTER_THE_BACKUP);
    const changed = sql(DATABASE, RELEASE_N_STATE);
    expect(changed).not.toBe(dumped);

    const restore = run("restore.sh");

    expect(`${restore.stdout}${restore.stderr}`).not.toContain(
      "already exists",
    );
    expect(restore.status).toBe(0);
    expect(restore.stdout).toContain(
      `Restore Completed: ${DATABASE} holds the backup ${dumpName}.`,
    );
    expect(restore.stdout).toContain(
      "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
    );

    // What was dumped, exactly, brought up to N+1: its table made again, empty.
    expect(sql(DATABASE, RELEASE_N_STATE)).toBe(dumped);
    expect(tablesOf(DATABASE)).toBe(
      "InstanceEncryptionKeyCheck Log Project TeamMember User Workflow migrations",
    );
    expect(sql(DATABASE, 'SELECT count(*) FROM "Workflow";')).toBe("0");
    expect(
      sql(
        DATABASE,
        'SELECT string_agg("name", \' \' ORDER BY "id") FROM "migrations";',
      ),
    ).toBe("ReleaseN ReleaseNPlus1");

    // The database it replaced, as it was, beside it; nothing else left behind.
    const kept = databases().filter((name) => {
      return name.startsWith(`${DATABASE}_old_`);
    });
    expect(kept).toHaveLength(1);
    expect(databases()).toEqual([DATABASE, kept[0]].sort());
    expect(sql(kept[0], RELEASE_N_STATE)).toBe(changed);
    expect(sql(kept[0], 'SELECT count(*) FROM "Workflow";')).toBe("1");
    expect(restore.stdout).toContain(`DROP DATABASE "${kept[0]}"`);

    // Saved first, too, and restorable as a backup is.
    const saved = fs
      .readdirSync(path.join(directory, "Backups"))
      .filter((file) => {
        return file.startsWith("before-restore-");
      });
    expect(saved).toHaveLength(1);
    expect(
      docker([
        "run",
        "--rm",
        "--volume",
        `${path.join(directory, "Backups")}:/backups`,
        POSTGRES_IMAGE,
        "pg_restore",
        "--list",
        `/backups/${saved[0]}`,
      ]).output,
    ).toContain("TABLE public Workflow");

    // OneUptime was stopped first and started after.
    const compose = fs.readFileSync(
      path.join(directory, "compose.log"),
      "utf8",
    );
    expect(compose).toContain("compose stop app probe-1\n");
    expect(compose.indexOf("compose stop app probe-1")).toBeLessThan(
      compose.indexOf(" app migrate"),
    );
  });

  test("a key in config.env that is not the backup's stops it before anything changes", () => {
    const before = sql(DATABASE, RELEASE_N_STATE);
    const databasesBefore = databases();
    writeConfig(["ENCRYPTION_SECRET=the-key-of-another-installation"]);

    try {
      const restore = run("restore.sh", {}, [dumpName]);

      expect(restore.status).toBe(3);
      expect(restore.stderr).toContain(
        "Restore stopped, and nothing was changed: ENCRYPTION_SECRET in config.env is not the key this backup was encrypted with.",
      );
      expect(sql(DATABASE, RELEASE_N_STATE)).toBe(before);
      expect(databases()).toEqual(databasesBefore);
    } finally {
      writeConfig();
    }
  });

  test("a backup that pg_restore cannot finish leaves the database as it was, and the one it began is dropped", () => {
    const before = sql(DATABASE, RELEASE_N_STATE);
    const whole = fs.readFileSync(path.join(directory, "Backups", dumpName));
    // The list of what it holds, whole, and half of its rows: it reads, and fails half way.
    const damaged = `db-2026-12-01T0000Z-v${VERSION}.backup`;
    fs.writeFileSync(
      path.join(directory, "Backups", damaged),
      whole.subarray(0, Math.floor(whole.length / 2)),
    );

    try {
      const restore = run("restore.sh", {}, [damaged]);

      expect(restore.status).not.toBe(0);
      expect(restore.stderr).toMatch(
        /Restore failed at: Restoring the backup into a new database, oneuptimedb_restore_\d{14}\./,
      );
      expect(restore.stderr).toMatch(
        /The new database oneuptimedb_restore_\d{14} was dropped\./,
      );
      expect(restore.stderr).toContain(`${DATABASE} was not changed.`);
      expect(sql(DATABASE, RELEASE_N_STATE)).toBe(before);
      expect(
        databases().filter((name) => {
          return name.includes("_restore_");
        }),
      ).toEqual([]);
    } finally {
      fs.rmSync(path.join(directory, "Backups", damaged), { force: true });
    }
  });

  test("a migration that fails leaves the database as it was", () => {
    const before = sql(DATABASE, RELEASE_N_STATE);
    const restore = run("restore.sh", { RUNTIME_MIGRATE_FAILS: "1" }, [
      dumpName,
      "--no-safety-backup",
    ]);

    expect(restore.status).not.toBe(0);
    expect(restore.stderr).toMatch(
      /Restore failed at: Bringing \S+_restore_\d{14} up to OneUptime/,
    );
    expect(restore.stderr).toContain(`${DATABASE} was not changed.`);
    expect(sql(DATABASE, RELEASE_N_STATE)).toBe(before);
    expect(
      databases().filter((name) => {
        return name.includes("_restore_");
      }),
    ).toEqual([]);
  });

  test("a user that may not create databases is told so, and nothing changes", () => {
    const before = sql(DATABASE, RELEASE_N_STATE);
    sql(
      "postgres",
      "CREATE ROLE restorer LOGIN NOCREATEDB PASSWORD 'restorer-password';",
    );
    writeConfig([
      "DATABASE_RESTORE_USERNAME=restorer",
      "DATABASE_RESTORE_PASSWORD=restorer-password",
    ]);

    try {
      const restore = run("restore.sh", {}, [dumpName]);

      expect(restore.status).toBe(1);
      expect(restore.stderr).toContain(
        "The database user restorer may not create databases, which a restore needs",
      );
      expect(sql(DATABASE, RELEASE_N_STATE)).toBe(before);
    } finally {
      writeConfig();
    }
  });

  test("a user that may create databases but not rename this one, which it does not own, is told so before the backup is restored", () => {
    const before = sql(DATABASE, RELEASE_N_STATE);
    const databasesBefore = databases();
    sql(
      "postgres",
      "CREATE ROLE creator LOGIN CREATEDB PASSWORD 'creator-password';",
    );
    writeConfig([
      "DATABASE_RESTORE_USERNAME=creator",
      "DATABASE_RESTORE_PASSWORD=creator-password",
    ]);

    try {
      const restore = run("restore.sh", {}, [dumpName]);

      expect(restore.status).toBe(1);
      expect(restore.stderr).toContain(
        `The database user creator may not rename ${DATABASE}, which a restore needs: it puts the restored database in its place. ${DATABASE} belongs to postgres:`,
      );
      expect(sql(DATABASE, RELEASE_N_STATE)).toBe(before);
      expect(databases()).toEqual(databasesBefore);
    } finally {
      writeConfig();
    }
  });
});
