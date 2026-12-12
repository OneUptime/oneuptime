#!/usr/bin/env node
"use strict";

/*
 * Writes the database baseline the Rust `oneuptime migrate` builds a new
 * installation from: what the Node release's own migrate job leaves in an
 * empty PostgreSQL and ClickHouse.
 *
 *   npm run generate-rust-baseline            # rewrite the committed baseline
 *   npm run generate-rust-baseline -- --check # exit 1 if it is out of date
 *   node GenerateDatabaseBaseline.js --compare-postgres <pg_dump file>
 *       # exit 1 unless the schema in that dump (of a database `oneuptime
 *       # migrate` made) is the baseline's, with Rust's own ou_ tables
 *
 * It starts a throwaway PostgreSQL, ClickHouse (with the one-node `oneuptime`
 * cluster of Clickhouse/config.d/cluster.xml, as every install runs it) and
 * Valkey in Docker, runs packages/App/Migrate.ts against them with no
 * optional configuration, and reads back:
 *
 *   rust/crates/ou-db-pg/baseline/schema.sql
 *       pg_dump --schema-only, less what changes from one dump to the next
 *       (\restrict keys, server versions) and the session settings, which
 *       `oneuptime migrate` sets for itself. The dump is replayed into an
 *       empty database and that one is dumped: Postgres prints a few
 *       expressions (`x IN ('a', 'b')` in an index's WHERE) differently once
 *       it has read them back, and the replayed form is the one a database
 *       made from this file prints, so --compare-postgres can ask for it.
 *   rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv
 *       The TypeORM migrations the release applied, in order: written to the
 *       `migrations` table, so the Node release can take over a database
 *       Rust built (a rollback) without running them again.
 *   rust/crates/ou-db-pg/baseline/data_migrations.txt
 *       The data migrations an empty database is done with, written to
 *       `DataMigrations`. PENDING_IN_RUST below would stay out, for Rust to
 *       run itself; there are none.
 *   rust/crates/ou-db-pg/baseline/global_config.json
 *       The GlobalConfig row, less what is the installation's own
 *       (instanceId, createdAt, updatedAt), which `oneuptime migrate` makes.
 *   rust/crates/ou-db-ch/baseline/schema.sql
 *       SHOW CREATE of every ClickHouse table and materialized view: storage
 *       tables, then the Distributed tables over them, then the views. The
 *       database and cluster are __OU_DATABASE__ and __OU_CLUSTER__, which
 *       `oneuptime migrate` fills in from CLICKHOUSE_DATABASE and
 *       CLICKHOUSE_CLUSTER_NAME.
 *
 * The images are the ones every install runs (docker-compose.base.yml), so
 * the dumps read as production's do. Docs/migrations/README.md says when to
 * run this.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const crypto = require("crypto");

const REPO_ROOT = path.resolve(__dirname, "../..");
const PG_BASELINE_DIR = path.join(REPO_ROOT, "rust/crates/ou-db-pg/baseline");
const CH_BASELINE_DIR = path.join(REPO_ROOT, "rust/crates/ou-db-ch/baseline");

const POSTGRES_IMAGE = "postgres:15";
const CLICKHOUSE_IMAGE = "clickhouse/clickhouse-server:26.7.38.18";
const VALKEY_IMAGE = "valkey/valkey:9.1-alpine";

const DATABASE_NAME = "oneuptimedb";
const CLICKHOUSE_DATABASE = "oneuptime";
const CLICKHOUSE_CLUSTER = "oneuptime";
const CLICKHOUSE_PASSWORD = "baseline";
const POSTGRES_PASSWORD = "baseline";

/*
 * Data migrations the baseline leaves to run on the server itself: none.
 * UpdateGlobalConfigFromEnv, whose effect depends on the configuration a
 * server starts with, is recorded like every other: `oneuptime migrate`
 * writes what it writes from the server's configuration into the
 * GlobalConfig row it seeds (crates/ou-setup).
 */
const PENDING_IN_RUST = [];

// What the installation makes for itself when the baseline is applied.
const GLOBAL_CONFIG_OWN_COLUMNS = ["instanceId", "createdAt", "updatedAt"];

const PLACEHOLDER_DATABASE = "__OU_DATABASE__";
const PLACEHOLDER_CLUSTER = "__OU_CLUSTER__";

const RESTRICT_LINE = /^\\(un)?restrict /;
const DUMPED_BY_LINE = /^-- Dumped (from|by) /;
const SESSION_SETTING = /^(SET |SELECT pg_catalog\.set_config\()/;
const EXTENSION_COMMENT = /^COMMENT ON EXTENSION /;
const DISTRIBUTED_ENGINE = /ENGINE = Distributed\('([^']*)', '([^']*)', /;

// A table of Rust's own (ou_ prefix) and everything that belongs to it.
const RUST_OWN_OBJECT = /^-- Name: (ou_[A-Za-z0-9_]*)[ ;]/;
const RUST_OWN_INDEX_TARGET =
  /\bINDEX \S+ ON (?:ONLY )?public\.ou_[A-Za-z0-9_]* /;

function run(command, args, options) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
    ...options,
  });
  if (result.status !== 0) {
    throw new Error(
      `${command} ${args.join(" ")} failed (${result.status}):\n${result.stderr || result.stdout}`,
    );
  }
  return result.stdout;
}

function docker(args) {
  return run("docker", args);
}

function publishedPort(container, port) {
  const mapping = docker(["port", container, `${port}/tcp`]).trim();
  const first = mapping.split("\n")[0];
  return first.slice(first.lastIndexOf(":") + 1);
}

async function waitFor(what, check) {
  const deadline = Date.now() + 180000;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      if (await check()) {
        return;
      }
    } catch (err) {
      lastError = err;
    }
    await new Promise((resolve) => {
      setTimeout(resolve, 1000);
    });
  }
  throw new Error(`${what} did not become ready: ${lastError || "timed out"}`);
}

function startContainers(suffix) {
  const names = {
    postgres: `ou-baseline-pg-${suffix}`,
    clickhouse: `ou-baseline-ch-${suffix}`,
    valkey: `ou-baseline-valkey-${suffix}`,
  };
  docker([
    "run",
    "-d",
    "--name",
    names.postgres,
    "-e",
    "POSTGRES_USER=postgres",
    "-e",
    `POSTGRES_PASSWORD=${POSTGRES_PASSWORD}`,
    "-e",
    `POSTGRES_DB=${DATABASE_NAME}`,
    "-p",
    "127.0.0.1::5432",
    POSTGRES_IMAGE,
  ]);
  docker([
    "run",
    "-d",
    "--name",
    names.clickhouse,
    "--ulimit",
    "nofile=262144:262144",
    "-e",
    "CLICKHOUSE_USER=default",
    "-e",
    `CLICKHOUSE_PASSWORD=${CLICKHOUSE_PASSWORD}`,
    "-e",
    `CLICKHOUSE_DB=${CLICKHOUSE_DATABASE}`,
    "-e",
    "CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT=1",
    "-v",
    `${path.join(REPO_ROOT, "Clickhouse/config.d/cluster.xml")}:/etc/clickhouse-server/config.d/cluster.xml:ro`,
    "-v",
    `${path.join(REPO_ROOT, "Clickhouse/users.d/distributed-insert-tuning.xml")}:/etc/clickhouse-server/users.d/distributed-insert-tuning.xml:ro`,
    "-p",
    "127.0.0.1::8123",
    CLICKHOUSE_IMAGE,
  ]);
  docker([
    "run",
    "-d",
    "--name",
    names.valkey,
    "-p",
    "127.0.0.1::6379",
    VALKEY_IMAGE,
  ]);
  return names;
}

function removeContainers(names) {
  for (const name of Object.values(names)) {
    spawnSync("docker", ["rm", "-f", "-v", name], { stdio: "ignore" });
  }
}

function psql(container, sql) {
  return docker([
    "exec",
    container,
    "psql",
    "-U",
    "postgres",
    "-d",
    DATABASE_NAME,
    "-v",
    "ON_ERROR_STOP=1",
    "-At",
    "-c",
    sql,
  ]);
}

/*
 * One query over ClickHouse's HTTP interface. Every statement here only
 * reads, so a connection ClickHouse closed while it sat idle in the pool
 * (its keep-alive is seconds; the Node migrate between two queries takes
 * minutes) is tried again on a new one.
 */
async function clickhouse(port, sql) {
  let lastError = null;
  for (let attempt = 0; attempt < 3; attempt++) {
    let response;
    try {
      response = await fetch(`http://127.0.0.1:${port}/`, {
        method: "POST",
        headers: {
          "X-ClickHouse-User": "default",
          "X-ClickHouse-Key": CLICKHOUSE_PASSWORD,
        },
        body: sql,
      });
    } catch (err) {
      lastError = err;
      continue;
    }
    const text = await response.text();
    if (!response.ok) {
      throw new Error(`ClickHouse answered ${response.status}: ${text}`);
    }
    return text;
  }
  throw lastError;
}

function runNodeMigrate(ports) {
  /*
   * Only what the migrate job needs: no SMTP, Twilio, single sign-on, LLM or
   * capacity settings, so the baseline is what a server with none of them
   * set starts from.
   */
  const env = {
    PATH: process.env["PATH"],
    HOME: process.env["HOME"] || os.homedir(),
    NODE_ENV: "production",
    NODE_OPTIONS: "--max-old-space-size=8192",
    TS_NODE_TRANSPILE_ONLY: "1",
    LOG_LEVEL: "WARN",
    HOST: "localhost",
    HTTP_PROTOCOL: "http",
    BILLING_ENABLED: "false",
    ONEUPTIME_SECRET: "baseline-generation",
    ENCRYPTION_SECRET: "baseline-generation",
    DATABASE_HOST: "127.0.0.1",
    DATABASE_PORT: ports.postgres,
    DATABASE_USERNAME: "postgres",
    DATABASE_PASSWORD: POSTGRES_PASSWORD,
    DATABASE_NAME: DATABASE_NAME,
    DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS: "0",
    CLICKHOUSE_HOST: "127.0.0.1",
    CLICKHOUSE_PORT: ports.clickhouse,
    CLICKHOUSE_USER: "default",
    CLICKHOUSE_PASSWORD: CLICKHOUSE_PASSWORD,
    CLICKHOUSE_DATABASE: CLICKHOUSE_DATABASE,
    CLICKHOUSE_CLUSTER_NAME: CLICKHOUSE_CLUSTER,
    REDIS_HOST: "127.0.0.1",
    REDIS_PORT: ports.valkey,
  };
  const result = spawnSync(
    "node",
    ["--require", "ts-node/register", "Migrate.ts"],
    {
      cwd: path.join(REPO_ROOT, "packages/App"),
      env: env,
      encoding: "utf8",
      maxBuffer: 256 * 1024 * 1024,
    },
  );
  if (result.status !== 0) {
    throw new Error(
      `packages/App/Migrate.ts failed (${result.status}):\n${result.stdout}\n${result.stderr}`,
    );
  }
}

/*
 * pg_dump's output, less what differs between two dumps of the same schema
 * and the session settings `oneuptime migrate` makes for itself per
 * transaction.
 */
function cleanPostgresSchema(dump) {
  const kept = [];
  for (const line of dump.split("\n")) {
    if (
      RESTRICT_LINE.test(line) ||
      DUMPED_BY_LINE.test(line) ||
      SESSION_SETTING.test(line) ||
      EXTENSION_COMMENT.test(line)
    ) {
      continue;
    }
    kept.push(line);
  }
  const header = [
    "-- OneUptime PostgreSQL baseline: the schema the Node release's migrate job",
    "-- leaves in an empty database. Written by",
    "-- Scripts/RustCodegen/GenerateDatabaseBaseline.js; do not edit by hand.",
  ];
  return `${header.join("\n")}\n${kept
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim()}\n`;
}

function pgDump(container, database) {
  return docker([
    "exec",
    container,
    "pg_dump",
    "-U",
    "postgres",
    "-d",
    database,
    "--schema-only",
    "--no-owner",
    "--no-privileges",
  ]);
}

/*
 * Replays `dump` into a new database and dumps that: the form Postgres
 * prints back what it reads, which applying the baseline reproduces.
 */
function replayed(container, dump) {
  const database = "replayed";
  run("docker", [
    "exec",
    container,
    "psql",
    "-U",
    "postgres",
    "-v",
    "ON_ERROR_STOP=1",
    "-q",
    "-c",
    `CREATE DATABASE ${database}`,
  ]);
  run(
    "docker",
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
      "-q",
    ],
    { input: dump },
  );
  return pgDump(container, database);
}

/*
 * A dump's sections (each starts at a `-- Name:` comment), less those of
 * Rust's own ou_ tables and their constraints and indexes.
 */
function withoutRustOwnObjects(schema) {
  const sections = schema.split(/\n(?=--\n-- Name: )/);
  return sections
    .filter((section) => {
      const name = section.split("\n").find((line) => {
        return line.startsWith("-- Name: ");
      });
      if (!name) {
        return true;
      }
      // An object of its own, or one of an ou_ table that pg_dump names
      // after the table: "-- Name: ou_jobs ou_jobs_pkey; Type: CONSTRAINT".
      if (RUST_OWN_OBJECT.test(name)) {
        return false;
      }
      // An index pg_dump names on its own: "-- Name: idx_ou_jobs_active_idem;
      // Type: INDEX", over "CREATE ... INDEX ... ON public.ou_jobs ...".
      return !(
        /; Type: INDEX;/.test(name) && RUST_OWN_INDEX_TARGET.test(section)
      );
    })
    .join("\n");
}

/*
 * Exit 1 unless the database in `dumpFile` (pg_dump --schema-only of a
 * database `oneuptime migrate` made) has the committed baseline's schema.
 */
function comparePostgres(dumpFile) {
  const expected = fs.readFileSync(
    path.join(PG_BASELINE_DIR, "schema.sql"),
    "utf8",
  );
  const actual = cleanPostgresSchema(fs.readFileSync(dumpFile, "utf8"));
  const left = withoutRustOwnObjects(expected).split("\n");
  const right = withoutRustOwnObjects(actual).split("\n");
  if (left.join("\n") === right.join("\n")) {
    // eslint-disable-next-line no-console
    console.log(
      "The database oneuptime migrate made has the Node release's schema.",
    );
    return;
  }
  const differences = [];
  for (let i = 0; i < Math.max(left.length, right.length); i++) {
    if (left[i] !== right[i]) {
      differences.push(`line ${i + 1}:\n- ${left[i]}\n+ ${right[i]}`);
      if (differences.length === 10) {
        break;
      }
    }
  }
  // eslint-disable-next-line no-console
  console.error(
    [
      "The database oneuptime migrate made does not have the baseline's schema (- baseline, + database):",
      ...differences,
    ].join("\n"),
  );
  process.exit(1);
}

function readTypeormMigrations(container) {
  return psql(
    container,
    "SELECT \"timestamp\" || E'\\t' || name FROM migrations ORDER BY id",
  )
    .trim()
    .split("\n")
    .filter((line) => {
      return line.length > 0;
    });
}

function readDataMigrations(container) {
  return psql(
    container,
    'SELECT name FROM "DataMigrations" ORDER BY "executedAt", "createdAt", name',
  )
    .trim()
    .split("\n")
    .filter((name) => {
      return name.length > 0 && !PENDING_IN_RUST.includes(name);
    });
}

function readGlobalConfig(container) {
  const rows = psql(
    container,
    'SELECT row_to_json(g)::text FROM "GlobalConfig" g',
  )
    .trim()
    .split("\n")
    .filter((line) => {
      return line.length > 0;
    });
  if (rows.length !== 1) {
    throw new Error(`expected one GlobalConfig row, found ${rows.length}`);
  }
  const row = JSON.parse(rows[0]);
  for (const column of GLOBAL_CONFIG_OWN_COLUMNS) {
    delete row[column];
  }
  const sorted = {};
  for (const key of Object.keys(row).sort()) {
    sorted[key] = row[key];
  }
  return `${JSON.stringify(sorted, null, 2)}\n`;
}

function templateClickhouseStatement(statement) {
  const databasePrefix = new RegExp(
    `(^|[\\s(,])${CLICKHOUSE_DATABASE}\\.`,
    "g",
  );
  let out = statement.replace(databasePrefix, `$1${PLACEHOLDER_DATABASE}.`);
  out = out.replace(DISTRIBUTED_ENGINE, (match, cluster, database) => {
    if (cluster !== CLICKHOUSE_CLUSTER || database !== CLICKHOUSE_DATABASE) {
      throw new Error(`unexpected Distributed engine: ${match}`);
    }
    return `ENGINE = Distributed('${PLACEHOLDER_CLUSTER}', '${PLACEHOLDER_DATABASE}', `;
  });
  return out;
}

function clickhouseOrder(engine) {
  if (engine === "MaterializedView") {
    return 2;
  }
  if (engine === "Distributed") {
    return 1;
  }
  return 0;
}

async function readClickhouseSchema(port) {
  const listing = await clickhouse(
    port,
    `SELECT name, engine FROM system.tables WHERE database = '${CLICKHOUSE_DATABASE}' ORDER BY name FORMAT TSV`,
  );
  const tables = listing
    .trim()
    .split("\n")
    .filter((line) => {
      return line.length > 0;
    })
    .map((line) => {
      const [name, engine] = line.split("\t");
      return { name: name, engine: engine };
    })
    .sort((a, b) => {
      const order = clickhouseOrder(a.engine) - clickhouseOrder(b.engine);
      if (order !== 0) {
        return order;
      }
      return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
    });
  const parts = [
    "-- OneUptime ClickHouse baseline: the tables and materialized views the Node",
    "-- release's migrate job creates. Written by",
    "-- Scripts/RustCodegen/GenerateDatabaseBaseline.js; do not edit by hand.",
    `-- ${PLACEHOLDER_DATABASE} and ${PLACEHOLDER_CLUSTER} are CLICKHOUSE_DATABASE and`,
    "-- CLICKHOUSE_CLUSTER_NAME; each statement follows its `-- ou:statement` line.",
  ];
  for (const table of tables) {
    const create = await clickhouse(
      port,
      `SHOW CREATE TABLE ${CLICKHOUSE_DATABASE}.\`${table.name}\` FORMAT TSVRaw`,
    );
    parts.push("");
    parts.push(`-- ou:statement ${table.name}`);
    parts.push(templateClickhouseStatement(create.trim()));
  }
  return `${parts.join("\n")}\n`;
}

function sha256(text) {
  return crypto.createHash("sha256").update(text).digest("hex");
}

async function generate() {
  const suffix = `${process.pid}-${crypto.randomBytes(3).toString("hex")}`;
  const names = startContainers(suffix);
  try {
    const ports = {
      postgres: publishedPort(names.postgres, 5432),
      clickhouse: publishedPort(names.clickhouse, 8123),
      valkey: publishedPort(names.valkey, 6379),
    };
    await waitFor("PostgreSQL", () => {
      return (
        spawnSync("docker", [
          "exec",
          names.postgres,
          "pg_isready",
          "-U",
          "postgres",
          "-d",
          DATABASE_NAME,
        ]).status === 0
      );
    });
    await waitFor("ClickHouse", async () => {
      const clusters = await clickhouse(
        ports.clickhouse,
        `SELECT count() FROM system.clusters WHERE cluster = '${CLICKHOUSE_CLUSTER}'`,
      );
      return clusters.trim() === "1";
    });
    await waitFor("Valkey", () => {
      return (
        spawnSync("docker", ["exec", names.valkey, "valkey-cli", "ping"])
          .status === 0
      );
    });

    runNodeMigrate(ports);

    const schema = replayed(
      names.postgres,
      pgDump(names.postgres, DATABASE_NAME),
    );

    return {
      [path.join(PG_BASELINE_DIR, "schema.sql")]: cleanPostgresSchema(schema),
      [path.join(PG_BASELINE_DIR, "typeorm_migrations.tsv")]:
        `${readTypeormMigrations(names.postgres).join("\n")}\n`,
      [path.join(PG_BASELINE_DIR, "data_migrations.txt")]:
        `${readDataMigrations(names.postgres).join("\n")}\n`,
      [path.join(PG_BASELINE_DIR, "global_config.json")]: readGlobalConfig(
        names.postgres,
      ),
      [path.join(CH_BASELINE_DIR, "schema.sql")]: await readClickhouseSchema(
        ports.clickhouse,
      ),
    };
  } finally {
    removeContainers(names);
  }
}

async function main() {
  const compareAt = process.argv.indexOf("--compare-postgres");
  if (compareAt !== -1) {
    comparePostgres(process.argv[compareAt + 1]);
    return;
  }
  const check = process.argv.includes("--check");
  const files = await generate();
  const stale = [];
  for (const [file, content] of Object.entries(files)) {
    const relative = path.relative(REPO_ROOT, file);
    const current = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
    if (current === content) {
      continue;
    }
    if (check) {
      stale.push(relative);
      continue;
    }
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
    // eslint-disable-next-line no-console
    console.log(`wrote ${relative} (sha256 ${sha256(content).slice(0, 12)})`);
  }
  if (stale.length > 0) {
    // eslint-disable-next-line no-console
    console.error(
      [
        "The Rust database baseline is out of date with the Node release's migrations:",
        ...stale.map((file) => {
          return `  ${file}`;
        }),
        "",
        "Run `npm run generate-rust-baseline` and commit what it changes",
        "(Docs/migrations/README.md says why).",
      ].join("\n"),
    );
    process.exit(1);
  }
  if (check) {
    // eslint-disable-next-line no-console
    console.log(
      "The Rust database baseline matches the Node release's migrations.",
    );
  }
}

module.exports = {
  cleanPostgresSchema,
  withoutRustOwnObjects,
  templateClickhouseStatement,
  clickhouseOrder,
  PENDING_IN_RUST,
};

if (require.main === module) {
  main().catch((err) => {
    // eslint-disable-next-line no-console
    console.error(err);
    process.exit(1);
  });
}
