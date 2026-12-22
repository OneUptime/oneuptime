"use strict";

/**
 * backup.sh --with-clickhouse and restore.sh --with-clickhouse, and ClickHouse's
 * native backup and restore, against a real ClickHouse (#12901, #12902, #12909).
 *
 * OneUptime keeps a model's rows in ClickHouse in a <Table>Local table, reads
 * and writes them through a <Table> Distributed table over it, and an
 * <Aggregate>_mv materialized view adds to <Aggregate>Local what each insert
 * into the table it reads counts. backup.sh --with-clickhouse used to export
 * every one of them, and restore.sh to drop each table and insert its file
 * back: rows went in again through the Distributed tables and the views, so
 * aggregates came back counted more than once, and a table that failed left
 * ClickHouse partly restored.
 *
 * Here ClickHouse runs as docker-compose.base.yml runs it - its image, its
 * environment and its drop-ins, so a 1-node "oneuptime" cluster with its own
 * Keeper - and holds OneUptime's kind of schema: a log table counted by an
 * aggregate, a metric table summed by another, over 250 days, and Security
 * Events' vaults. backup.sh backs it up, the data changes, and restore.sh
 * must give back exactly what was backed up: count() of every Local table,
 * and countMerge and sumMerge of every aggregate, as they were; each view
 * once; the vaults empty. Once ClickHouse restarts, a new row is still counted
 * once: the database the restore set aside holds no view that would write
 * into the restored tables too. A restore whose migration fails leaves
 * ClickHouse as it was.
 *
 * backup.sh --clickhouse-native-backup=File('clickhouse-{BACKUP}/') - the
 * destination the docs give, which ClickHouse writes in its own volume - and
 * restore.sh --clickhouse-native-restore must do the same (#12902). A native
 * backup to S3 that ClickHouse cannot make says why with no key in it, and
 * puts none on a command line.
 *
 * What the scripts ask of Docker Compose is stubbed, as in
 * RestoreRuntime.test.js, against a throwaway postgres:15: `docker compose
 * exec ... clickhouse` runs in the ClickHouse container, and npm run migrate
 * makes the Distributed tables, views and vaults with the statements
 * OneUptime would make them with (SCHEMA), before its migrations run.
 *
 * Needs Docker, and pulls postgres:15 and the ClickHouse image
 * docker-compose.base.yml runs. Ops Config Test runs it with
 * RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1; without it the suite is skipped.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  withoutRegistryPrefix,
} = require("../../Scripts/Install/ImageRegistry");
const { copyBackupScriptFiles } = require("./Utils/BackupScriptFiles");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeRuntime = RUN ? describe : describe.skip;

const POSTGRES_IMAGE = "postgres:15";
const DATABASE = "oneuptimedb";
const CLICKHOUSE_DATABASE = "oneuptime";
const VERSION = "18.3.0";

jest.setTimeout(15 * 60 * 1000);

/*
 * The tables, Distributed tables and views OneUptime makes, as
 * AnalyticsTableManagement makes them on the "oneuptime" cluster
 * (ClusterConfig.ts): each statement makes only what is not there, as npm
 * run migrate does.
 */
const SCHEMA = `
CREATE DATABASE IF NOT EXISTS oneuptime ON CLUSTER 'oneuptime';
CREATE TABLE IF NOT EXISTS oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' (projectId String, severityText String, time DateTime, body String) ENGINE = ReplicatedMergeTree PARTITION BY toYYYYMMDD(time) ORDER BY (projectId, time);
CREATE TABLE IF NOT EXISTS oneuptime.LogItemV3 ON CLUSTER 'oneuptime' AS oneuptime.LogItemV3Local ENGINE = Distributed('oneuptime', oneuptime, LogItemV3Local, cityHash64(projectId));
CREATE TABLE IF NOT EXISTS oneuptime.LogCountBaselineLocal ON CLUSTER 'oneuptime' (projectId String, severityText String, day Date, logCountState AggregateFunction(count)) ENGINE = ReplicatedAggregatingMergeTree PARTITION BY toYYYYMM(day) ORDER BY (projectId, severityText, day);
CREATE TABLE IF NOT EXISTS oneuptime.LogCountBaseline ON CLUSTER 'oneuptime' AS oneuptime.LogCountBaselineLocal ENGINE = Distributed('oneuptime', oneuptime, LogCountBaselineLocal, cityHash64(projectId));
CREATE MATERIALIZED VIEW IF NOT EXISTS oneuptime.LogCountBaseline_mv ON CLUSTER 'oneuptime' TO oneuptime.LogCountBaselineLocal AS SELECT projectId, severityText, toDate(time) AS day, countState() AS logCountState FROM oneuptime.LogItemV3Local GROUP BY projectId, severityText, day;
CREATE TABLE IF NOT EXISTS oneuptime.MetricItemV1Local ON CLUSTER 'oneuptime' (projectId String, name String, time DateTime, value Float64) ENGINE = ReplicatedMergeTree PARTITION BY toYYYYMMDD(time) ORDER BY (projectId, name, time);
CREATE TABLE IF NOT EXISTS oneuptime.MetricItemV1 ON CLUSTER 'oneuptime' AS oneuptime.MetricItemV1Local ENGINE = Distributed('oneuptime', oneuptime, MetricItemV1Local, cityHash64(projectId));
CREATE TABLE IF NOT EXISTS oneuptime.MetricDailySumLocal ON CLUSTER 'oneuptime' (projectId String, name String, day Date, valueSum AggregateFunction(sum, Float64), valueCount AggregateFunction(count)) ENGINE = ReplicatedAggregatingMergeTree PARTITION BY toYYYYMM(day) ORDER BY (projectId, name, day);
CREATE TABLE IF NOT EXISTS oneuptime.MetricDailySum ON CLUSTER 'oneuptime' AS oneuptime.MetricDailySumLocal ENGINE = Distributed('oneuptime', oneuptime, MetricDailySumLocal, cityHash64(projectId));
CREATE MATERIALIZED VIEW IF NOT EXISTS oneuptime.MetricDailySum_mv ON CLUSTER 'oneuptime' TO oneuptime.MetricDailySumLocal AS SELECT projectId, name, toDate(time) AS day, sumState(value) AS valueSum, countState() AS valueCount FROM oneuptime.MetricItemV1Local GROUP BY projectId, name, day;
CREATE TABLE IF NOT EXISTS oneuptime.SecurityUserVaultV1Local ON CLUSTER 'oneuptime' (projectId String, token String, value String) ENGINE = ReplicatedReplacingMergeTree ORDER BY (projectId, token);
CREATE TABLE IF NOT EXISTS oneuptime.SecurityUserVaultV1 ON CLUSTER 'oneuptime' AS oneuptime.SecurityUserVaultV1Local ENGINE = Distributed('oneuptime', oneuptime, SecurityUserVaultV1Local, cityHash64(projectId));
CREATE TABLE IF NOT EXISTS oneuptime.SecurityAddressVaultV1Local ON CLUSTER 'oneuptime' (projectId String, token String, value String) ENGINE = ReplicatedReplacingMergeTree ORDER BY (projectId, token);
CREATE TABLE IF NOT EXISTS oneuptime.SecurityAddressVaultV1 ON CLUSTER 'oneuptime' AS oneuptime.SecurityAddressVaultV1Local ENGINE = Distributed('oneuptime', oneuptime, SecurityAddressVaultV1Local, cityHash64(projectId));
`;

// 4000 log lines and 4000 metric points, an hour and a half apart: 250 days, a partition each.
const ROWS = `
INSERT INTO oneuptime.LogItemV3Local SELECT concat('project-', toString(number % 3)), if(number % 5 = 0, 'ERROR', 'INFO'), toDateTime('2026-03-01 00:00:00') + number * 5400, concat('line ', toString(number)) FROM numbers(4000) SETTINGS max_partitions_per_insert_block = 0;
INSERT INTO oneuptime.MetricItemV1Local SELECT concat('project-', toString(number % 3)), if(number % 2 = 0, 'cpu', 'memory'), toDateTime('2026-03-01 00:00:00') + number * 5400, (number % 97) / 4 FROM numbers(4000) SETTINGS max_partitions_per_insert_block = 0;
INSERT INTO oneuptime.SecurityUserVaultV1Local VALUES ('project-0', 'user-token', 'ada@example.com');
INSERT INTO oneuptime.SecurityAddressVaultV1Local VALUES ('project-0', 'address-token', '203.0.113.7');
`;

// What changed after the backup: more log lines and metric points, and an erasure.
const CHANGES_AFTER_THE_BACKUP = `
INSERT INTO oneuptime.LogItemV3Local SELECT 'project-0', 'INFO', toDateTime('2026-11-20 00:00:00') + number * 60, 'after the backup' FROM numbers(700);
INSERT INTO oneuptime.MetricItemV1Local SELECT 'project-1', 'cpu', toDateTime('2026-11-20 00:00:00') + number * 60, 2.5 FROM numbers(300);
TRUNCATE TABLE oneuptime.SecurityUserVaultV1Local;
`;

// The Distributed tables npm run migrate makes.
const DISTRIBUTED_TABLES = [
  "LogCountBaseline",
  "LogItemV3",
  "MetricDailySum",
  "MetricItemV1",
  "SecurityAddressVaultV1",
  "SecurityUserVaultV1",
];

// The rows of every Local table, and what each aggregate holds, as numbers.
const STATE = `
SELECT
  (SELECT count() FROM oneuptime.LogItemV3Local) AS logs,
  (SELECT count() FROM oneuptime.LogCountBaselineLocal) AS logCountRows,
  (SELECT toUInt64(countMerge(logCountState)) FROM oneuptime.LogCountBaselineLocal) AS logCount,
  (SELECT count() FROM oneuptime.MetricItemV1Local) AS metrics,
  (SELECT count() FROM oneuptime.MetricDailySumLocal) AS metricSumRows,
  (SELECT sumMerge(valueSum) FROM oneuptime.MetricDailySumLocal) AS metricSum,
  (SELECT toUInt64(countMerge(valueCount)) FROM oneuptime.MetricDailySumLocal) AS metricCount,
  (SELECT count() FROM oneuptime.SecurityUserVaultV1Local) AS userVault,
  (SELECT count() FROM oneuptime.SecurityAddressVaultV1Local) AS addressVault
SETTINGS output_format_json_quote_64bit_integers = 0
FORMAT JSONEachRow
`;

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

/**
 * docker-compose.base.yml's clickhouse service: its image, its environment
 * with `settings` for the config.env values it names (and the defaults it
 * gives the others), and the drop-ins it mounts, as [file, mount point].
 */
function composeClickhouse(settings) {
  const compose = fs.readFileSync(
    path.join(REPO_ROOT, "docker-compose.base.yml"),
    "utf8",
  );
  const service = /^ {2}clickhouse:\n([\s\S]*?)(?=^ {2}\S)/m.exec(compose)[1];
  const environment = {};

  for (const [, name, value] of service.matchAll(/^ {6}([A-Z_]+): (.+)$/gm)) {
    const withDefault = /^\$\{[A-Z_]+:-(.*)\}$/.exec(value);
    const fromConfig = /^\$\{([A-Z_]+)\}$/.exec(value);

    if (withDefault) {
      environment[name] = withDefault[1];
    } else if (fromConfig) {
      environment[name] = settings[fromConfig[1]];
    } else {
      environment[name] = value;
    }
  }

  return {
    // As Docker Hub names it: IMAGE_REGISTRY is empty here (#12978).
    image: withoutRegistryPrefix(/^ {4}image: (\S+)$/m.exec(service)[1]),
    environment,
    dropIns: [
      ...service.matchAll(
        /^ {6}- \.\/(Clickhouse\/\S+):(\/etc\/clickhouse-server\/\S+)$/gm,
      ),
    ].map((match) => {
      return [path.join(REPO_ROOT, match[1]), match[2]];
    }),
  };
}

describeRuntime(
  "backup.sh and restore.sh's ClickHouse parts against a real ClickHouse (#12901, #12902, #12909)",
  () => {
    const name = `oneuptime-ops-chbackup-${process.pid}-${crypto
      .randomBytes(3)
      .toString("hex")}`;
    const postgres = `${name}-postgres`;
    const clickhouseContainer = `${name}-clickhouse`;
    const postgresPassword = crypto.randomBytes(24).toString("hex");
    const clickhousePassword = crypto.randomBytes(24).toString("hex");
    let directory;
    let argvLog;
    let dumpName;

    /** Runs SQL in ClickHouse, as its container's user, and answers what it printed. */
    function clickhouse(statements) {
      return mustDocker(
        [
          "exec",
          "-i",
          clickhouseContainer,
          "clickhouse-client",
          "--multiquery",
        ],
        { input: statements },
      ).stdout.trim();
    }

    /** Waits until ClickHouse is its container's server, not the one its entrypoint starts first, and its Keeper answers. */
    function waitForClickhouse() {
      const deadline = Date.now() + 3 * 60 * 1000;

      for (;;) {
        const server = docker([
          "exec",
          clickhouseContainer,
          "bash",
          "-c",
          "tr '\\0' ' ' < /proc/1/cmdline",
        ]).stdout;

        if (
          server.startsWith("clickhouse-server") &&
          docker([
            "exec",
            clickhouseContainer,
            "clickhouse-client",
            "--query",
            "SELECT count() FROM system.zookeeper WHERE path = '/'",
          ]).status === 0
        ) {
          return;
        }

        if (Date.now() > deadline) {
          throw new Error(
            `ClickHouse in ${clickhouseContainer} did not start: ${
              docker(["logs", "--tail", "50", clickhouseContainer]).output
            }`,
          );
        }
        spawnSync("sleep", ["1"]);
      }
    }

    /** What every Local table and aggregate holds, once ClickHouse has merged the aggregates' rows. */
    function state() {
      clickhouse(
        "OPTIMIZE TABLE oneuptime.LogCountBaselineLocal FINAL; OPTIMIZE TABLE oneuptime.MetricDailySumLocal FINAL;",
      );

      return JSON.parse(clickhouse(STATE));
    }

    /** Each materialized view ClickHouse has, as <database>.<name>. */
    function views() {
      return clickhouse(
        "SELECT concat(database, '.', name) FROM system.tables WHERE engine = 'MaterializedView' ORDER BY database, name FORMAT TSV",
      ).split("\n");
    }

    /** The Distributed tables of OneUptime's database. */
    function distributedTables() {
      return clickhouse(
        "SELECT name FROM system.tables WHERE database = 'oneuptime' AND engine = 'Distributed' ORDER BY name FORMAT TSV",
      ).split("\n");
    }

    /** OneUptime's database, and those a restore made beside it. */
    function clickhouseDatabases() {
      return clickhouse(
        "SELECT name FROM system.databases WHERE startsWith(name, 'oneuptime') ORDER BY name FORMAT TSV",
      ).split("\n");
    }

    /** Runs one of the scripts as npm run backup and npm run restore run them, in the copy. */
    function run(script, env, args) {
      const result = spawnSync("bash", [script, ...(args || [])], {
        cwd: directory,
        encoding: "utf8",
        input: "",
        timeout: 8 * 60 * 1000,
        env: Object.assign({}, process.env, {
          PATH: `${path.join(directory, "bin")}:${process.env.PATH}`,
          RUNTIME_CLICKHOUSE_CONTAINER: clickhouseContainer,
          RUNTIME_SCHEMA: SCHEMA,
          RUNTIME_LOG: path.join(directory, "compose.log"),
          RUNTIME_ARGV_LOG: argvLog,
          ...(env || {}),
        }),
      });

      return {
        status: result.status,
        stdout: result.stdout || "",
        stderr: result.stderr || "",
      };
    }

    beforeAll(() => {
      directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-chbackup-"));
      argvLog = path.join(directory, "docker.argv");

      for (const file of ["backup.sh", "restore.sh"]) {
        fs.copyFileSync(path.join(REPO_ROOT, file), path.join(directory, file));
      }
      // What they source and run beside them, as read from them: BackupVerify.sh (#12907) among them.
      copyBackupScriptFiles(directory);

      /*
       * `docker compose` as a running stack answers it: app and probe-1 run
       * beside the datastores, and the app runs VERSION. `docker compose
       * exec [-T] [-e NAME]... clickhouse` runs in the ClickHouse container.
       * npm run migrate makes what OneUptime makes in ClickHouse, then fails
       * when RUNTIME_MIGRATE_FAILS is set, as a migration of PostgreSQL's
       * would after it. Every other docker command is Docker's. Each docker
       * command's arguments, as ps shows them, go to RUNTIME_ARGV_LOG.
       */
      const realDocker = JSON.stringify(
        spawnSync("bash", ["--norc", "-c", "command -v docker"], {
          encoding: "utf8",
        }).stdout.trim(),
      );
      fs.mkdirSync(path.join(directory, "bin"));
      fs.writeFileSync(
        path.join(directory, "bin", "docker"),
        [
          "#!/bin/bash",
          'printf "%s\\n" "$*" >> "$RUNTIME_ARGV_LOG"',
          'if [ "$1" = "compose" ] && [ "$2" = "exec" ]; then',
          '  arguments=("${@:3}"); environment=()',
          '  while [ "${#arguments[@]}" -gt 0 ]; do',
          '    case "${arguments[0]}" in',
          '      -T) arguments=("${arguments[@]:1}") ;;',
          '      -e | --env) environment+=(-e "${arguments[1]}"); arguments=("${arguments[@]:2}") ;;',
          "      *) break ;;",
          "    esac",
          "  done",
          '  if [ "${arguments[0]}" = "clickhouse" ]; then',
          `    exec ${realDocker} exec -i "\${environment[@]}" "$RUNTIME_CLICKHOUSE_CONTAINER" "\${arguments[@]:1}"`,
          "  fi",
          "fi",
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
          `      printf "%s" "$RUNTIME_SCHEMA" | ${realDocker} exec -i "$RUNTIME_CLICKHOUSE_CONTAINER" clickhouse-client --multiquery > /dev/null || exit $?`,
          '      if [ -n "${RUNTIME_MIGRATE_FAILS:-}" ]; then echo "QueryFailedError: the migration failed" >&2; exit 1; fi',
          "      ;;",
          '    *" valkey sh -s") cat > /dev/null; printf "0\\n" ;;',
          "  esac",
          "  exit 0",
          "fi",
          `exec ${realDocker} "$@"`,
        ].join("\n"),
        { mode: 0o755 },
      );
      // npm start, and the report backup.sh sends to OneUptime: no server here.
      for (const command of ["npm", "node"]) {
        fs.writeFileSync(
          path.join(directory, "bin", command),
          "#!/bin/bash\nexit 0\n",
          {
            mode: 0o755,
          },
        );
      }

      // ClickHouse as docker-compose.base.yml runs it, its password in a file rather than on a command line.
      const service = composeClickhouse({
        CLICKHOUSE_USER: "default",
        CLICKHOUSE_PASSWORD: clickhousePassword,
        CLICKHOUSE_DATABASE,
      });
      const environmentFile = path.join(directory, "clickhouse.env");
      fs.writeFileSync(
        environmentFile,
        Object.entries(service.environment)
          .map(([key, value]) => {
            return `${key}=${value}`;
          })
          .join("\n") + "\n",
      );
      expect(service.dropIns.length).toBeGreaterThanOrEqual(4);
      mustDocker([
        "run",
        "-d",
        "--name",
        clickhouseContainer,
        "--env-file",
        environmentFile,
        ...service.dropIns.flatMap(([file, mountPoint]) => {
          return ["--volume", `${file}:${mountPoint}:ro`];
        }),
        service.image,
      ]);

      mustDocker([
        "run",
        "-d",
        "--rm",
        "--name",
        postgres,
        "-e",
        `POSTGRES_PASSWORD=${postgresPassword}`,
        "-p",
        "127.0.0.1::5432",
        POSTGRES_IMAGE,
      ]);

      // Ready once it answers on TCP: while initdb runs, it listens on its socket alone.
      const deadline = Date.now() + 2 * 60 * 1000;
      while (
        docker([
          "exec",
          postgres,
          "pg_isready",
          "-U",
          "postgres",
          "-h",
          "127.0.0.1",
        ]).status !== 0
      ) {
        if (Date.now() > deadline) {
          throw new Error(`PostgreSQL in ${postgres} did not start`);
        }
        spawnSync("sleep", ["1"]);
      }
      const port = /:(\d+)$/m.exec(
        mustDocker(["port", postgres, "5432/tcp"]).stdout,
      )[1];
      mustDocker(
        [
          "exec",
          "-i",
          postgres,
          "psql",
          "-U",
          "postgres",
          "-v",
          "ON_ERROR_STOP=1",
          "-q",
        ],
        {
          input: `CREATE DATABASE "${DATABASE}";\n\\connect ${DATABASE}\nCREATE TABLE "Project" ("_id" uuid PRIMARY KEY, "name" text NOT NULL);\nINSERT INTO "Project" VALUES ('11111111-1111-4111-8111-111111111111', 'Production');\n`,
        },
      );

      fs.writeFileSync(
        path.join(directory, "config.env"),
        [
          `DATABASE_PASSWORD=${postgresPassword}`,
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
          "CLICKHOUSE_USER=default",
          `CLICKHOUSE_PASSWORD=${clickhousePassword}`,
          `CLICKHOUSE_DATABASE=${CLICKHOUSE_DATABASE}`,
          "",
        ].join("\n"),
      );

      waitForClickhouse();
      clickhouse(SCHEMA);
      clickhouse(ROWS);
    });

    afterAll(() => {
      docker(["rm", "-f", "-v", clickhouseContainer]);
      // With its volume: --rm leaves the anonymous volume behind once rm -f removes the container first.
      docker(["rm", "-f", "-v", postgres]);
      if (directory) {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    });

    test("--with-clickhouse restores exactly what was backed up: each table once, each view once, the vaults empty, and a new row counted once after a restart", () => {
      const before = state();
      expect(before).toMatchObject({
        logs: 4000,
        logCount: 4000,
        metrics: 4000,
        metricCount: 4000,
        userVault: 1,
        addressVault: 1,
      });

      const backup = run("backup.sh", {}, ["--with-clickhouse"]);

      expect(`${backup.stdout}${backup.stderr}`).toContain(
        "ClickHouse backup completed successfully:",
      );
      expect(backup.status).toBe(0);

      // The tables that hold rows, once each: no Distributed table, no view, no vault.
      dumpName = fs
        .readdirSync(path.join(directory, "Backups"))
        .find((file) => {
          return file.startsWith("db-") && file.endsWith(".backup");
        });
      const exported = path.join(
        directory,
        "Backups",
        `clickhouse-${dumpName.slice("db-".length, -".backup".length)}`,
      );
      expect(fs.readdirSync(exported).sort()).toEqual([
        "LogCountBaselineLocal.ddl",
        "LogCountBaselineLocal.native",
        "LogItemV3Local.ddl",
        "LogItemV3Local.native",
        "MetricDailySumLocal.ddl",
        "MetricDailySumLocal.native",
        "MetricItemV1Local.ddl",
        "MetricItemV1Local.native",
      ]);

      clickhouse(CHANGES_AFTER_THE_BACKUP);
      const changed = state();
      expect(changed).toMatchObject({
        logs: 4700,
        logCount: 4700,
        metrics: 4300,
        metricCount: 4300,
        userVault: 0,
      });

      const restore = run("restore.sh", {}, [dumpName, "--with-clickhouse"]);

      expect(`${restore.stdout}${restore.stderr}`).toContain(
        `ClickHouse's ${CLICKHOUSE_DATABASE} is the restored database.`,
      );
      expect(restore.status).toBe(0);

      // Exactly what was backed up, but the vaults: OneUptime made them again, empty.
      expect(state()).toEqual({
        ...before,
        userVault: 0,
        addressVault: 0,
      });

      // Each view once, and the Distributed tables, which npm run migrate made in the restored database.
      expect(views()).toEqual([
        "oneuptime.LogCountBaseline_mv",
        "oneuptime.MetricDailySum_mv",
      ]);
      expect(distributedTables()).toEqual(DISTRIBUTED_TABLES);

      // The database from before, as it was, beside it, without its views.
      const databases = clickhouseDatabases();
      expect(databases).toHaveLength(2);
      expect(databases[0]).toBe(CLICKHOUSE_DATABASE);
      expect(databases[1]).toMatch(/^oneuptime_old_\d{14}$/);
      const setAside = databases[1];
      expect(
        clickhouse(`SELECT count() FROM \`${setAside}\`.LogItemV3Local`),
      ).toBe(String(changed.logs));
      expect(restore.stdout).toContain(`DROP DATABASE \`${setAside}\` SYNC`);

      // After a restart, a new row is counted once: no view of the database set aside writes into the restored tables.
      mustDocker(["restart", clickhouseContainer]);
      waitForClickhouse();
      clickhouse(
        "INSERT INTO oneuptime.LogItemV3Local VALUES ('project-0', 'INFO', '2026-12-01 00:00:00', 'one more'); INSERT INTO oneuptime.MetricItemV1Local VALUES ('project-0', 'cpu', '2026-12-01 00:00:00', 1.5);",
      );
      const afterOneMore = state();
      expect(afterOneMore.logCount).toBe(before.logCount + 1);
      expect(afterOneMore.metricCount).toBe(before.metricCount + 1);
      expect(afterOneMore.metricSum).toBe(before.metricSum + 1.5);
      expect(
        clickhouse(
          `SELECT countMerge(logCountState) FROM \`${setAside}\`.LogCountBaselineLocal`,
        ),
      ).toBe(String(changed.logCount));

      // ClickHouse's password went to clickhouse-client in its environment, never on a command line.
      expect(fs.readFileSync(argvLog, "utf8")).not.toContain(
        clickhousePassword,
      );
    });

    test("a restore whose migration fails leaves ClickHouse as it was: its database back in its place, with its views, and the restored one dropped", () => {
      const before = state();
      const viewsBefore = views();
      const databasesBefore = clickhouseDatabases();

      const restore = run("restore.sh", { RUNTIME_MIGRATE_FAILS: "1" }, [
        dumpName,
        "--with-clickhouse",
        "--no-safety-backup",
      ]);

      expect(restore.status).not.toBe(0);
      expect(restore.stderr).toMatch(
        /Restore failed at: Bringing \S+_restore_\d{14} up to OneUptime/,
      );
      expect(restore.stderr).toContain(
        `ClickHouse's ${CLICKHOUSE_DATABASE} is back as it was, with its views, and the restored one was dropped.`,
      );
      expect(state()).toEqual(before);
      expect(views()).toEqual(viewsBefore);
      expect(clickhouseDatabases()).toEqual(databasesBefore);
    });

    test("--clickhouse-native-backup=File('clickhouse-{BACKUP}/') and --clickhouse-native-restore give back exactly what was backed up: each table once, each view once, the vaults empty (#12902)", () => {
      // The dumps of the tests before: the one this backup writes is the only one.
      fs.rmSync(path.join(directory, "Backups"), {
        recursive: true,
        force: true,
      });
      clickhouse(
        "INSERT INTO oneuptime.SecurityUserVaultV1Local VALUES ('project-0', 'user-token', 'ada@example.com'); INSERT INTO oneuptime.SecurityAddressVaultV1Local VALUES ('project-0', 'address-token', '203.0.113.7');",
      );
      const before = state();
      expect(before).toMatchObject({ userVault: 1, addressVault: 1 });
      const databasesBefore = clickhouseDatabases();

      const backup = run("backup.sh", {}, [
        "--clickhouse-native-backup=File('clickhouse-{BACKUP}/')",
      ]);

      expect(`${backup.stdout}${backup.stderr}`).toContain(
        "ClickHouse native backup completed successfully (File).",
      );
      expect(backup.status).toBe(0);

      // In ClickHouse's volume, under the dump's name, and the record beside the dump says where.
      const dump = fs
        .readdirSync(path.join(directory, "Backups"))
        .find((file) => {
          return file.startsWith("db-") && file.endsWith(".backup");
        });
      const backupName = `clickhouse-${dump.slice("db-".length, -".backup".length)}`;
      expect(
        docker([
          "exec",
          clickhouseContainer,
          "test",
          "-f",
          `/var/lib/clickhouse/backups/${backupName}/.backup`,
        ]).status,
      ).toBe(0);
      expect(
        fs.readFileSync(
          path.join(directory, "Backups", backupName, "native-backup.txt"),
          "utf8",
        ),
      ).toContain(`\ndestination=File('${backupName}/')\n`);

      clickhouse(CHANGES_AFTER_THE_BACKUP);
      const changed = state();
      expect(changed).toMatchObject({
        logs: before.logs + 700,
        metrics: before.metrics + 300,
        userVault: 0,
      });

      const restore = run("restore.sh", {}, [
        dump,
        "--clickhouse-native-restore",
      ]);

      expect(`${restore.stdout}${restore.stderr}`).toContain(
        `ClickHouse's ${CLICKHOUSE_DATABASE} is the restored database.`,
      );
      expect(restore.status).toBe(0);
      expect(restore.stdout).toContain(`Restored File('${backupName}/') into `);

      // Exactly what was backed up, but the vaults, which it leaves out: OneUptime made them again, empty.
      expect(state()).toEqual({ ...before, userVault: 0, addressVault: 0 });
      expect(views()).toEqual([
        "oneuptime.LogCountBaseline_mv",
        "oneuptime.MetricDailySum_mv",
      ]);
      expect(distributedTables()).toEqual(DISTRIBUTED_TABLES);

      // The database from before beside it, as it was; nothing else is left of the restore.
      const added = clickhouseDatabases().filter((database) => {
        return !databasesBefore.includes(database);
      });
      expect(added).toHaveLength(1);
      expect(added[0]).toMatch(/^oneuptime_old_\d{14}$/);
      expect(
        clickhouse(`SELECT count() FROM \`${added[0]}\`.LogItemV3Local`),
      ).toBe(String(changed.logs));

      // A new row is counted once.
      clickhouse(
        "INSERT INTO oneuptime.LogItemV3Local VALUES ('project-0', 'INFO', '2026-12-02 00:00:00', 'one more');",
      );
      expect(state().logCount).toBe(before.logCount + 1);

      expect(fs.readFileSync(argvLog, "utf8")).not.toContain(
        clickhousePassword,
      );
    });

    test("a native backup to S3 that ClickHouse cannot make says why, with no key in it, and puts no key on a command line (#12902)", () => {
      const configPath = path.join(directory, "config.env");
      const config = fs.readFileSync(configPath, "utf8");
      const keyId = `AKIA${crypto.randomBytes(8).toString("hex").toUpperCase()}`;
      const secret = crypto.randomBytes(24).toString("hex");

      // ClickHouse's own HTTP port, which answers no S3 request.
      fs.writeFileSync(
        configPath,
        `${config}CLICKHOUSE_BACKUP_DESTINATION=S3('http://127.0.0.1:8123/bucket/clickhouse-{BACKUP}', '${keyId}', '${secret}')\n`,
      );

      try {
        const backup = run("backup.sh", {}, ["--clickhouse-native-backup"]);
        const said = `${backup.stdout}${backup.stderr}`;

        expect(said).toContain(
          `Starting native ClickHouse backup for database ${CLICKHOUSE_DATABASE} to S3(...)....`,
        );
        expect(said).toContain("ClickHouse native backup failed");
        expect(backup.status).toBe(1);

        for (const kept of [keyId, secret, clickhousePassword]) {
          expect(said).not.toContain(kept);
          expect(fs.readFileSync(argvLog, "utf8")).not.toContain(kept);
        }
      } finally {
        fs.writeFileSync(configPath, config);
      }
    });
  },
);
