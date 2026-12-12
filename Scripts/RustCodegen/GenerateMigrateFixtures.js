#!/usr/bin/env node
"use strict";

/*
 * Writes rust/crates/ou-setup/fixtures/node_migrate.json: what the Node
 * release's migrate job (packages/App/Migrate.ts) writes after the schema,
 * for the Rust `oneuptime migrate` to be checked against (crates/ou-setup).
 *
 *   node Scripts/RustCodegen/GenerateMigrateFixtures.js
 *
 * It reads where the datastores are from OU_TEST_PG_URL,
 * OU_TEST_CLICKHOUSE_URL and OU_TEST_VALKEY_URL, the settings the Rust tests
 * read (rust/crates/ou-testkit), makes a PostgreSQL database and a ClickHouse
 * database of its own there, and runs Migrate.ts three times against them:
 *
 *   fresh    an empty database, with every setting the steps after the
 *            schema read (UpdateGlobalConfigFromEnv, the ClickHouse page,
 *            the global LLM provider, the bundled global Runner, the first
 *            admin, help and support);
 *   changed  the same database, with the LLM provider and the Runner's key
 *            changed;
 *   off      the same database, with no LLM provider and no Runner replica.
 *
 * After each run it reads back the rows those steps write, then drops both
 * databases. Every value is the fixture's own: ENCRYPTION_SECRET and the
 * credentials below are made up, and say so.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const crypto = require("crypto");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const FIXTURE = path.join(
  REPO_ROOT,
  "rust/crates/ou-setup/fixtures/node_migrate.json",
);
const { Client } = require(
  path.join(REPO_ROOT, "packages/Common/node_modules/pg"),
);

const APP_VERSION = "18.8.0";
const ENCRYPTION_SECRET = "fixture-encryption-secret-for-the-migrate-parity";
const FIRST_ADMIN_PASSWORD = "fixture admin pass phrase with words";

// The settings of the first run; the later runs change some.
const FRESH_SETTINGS = {
  TWILIO_ACCOUNT_SID: "fixture-twilio-account",
  TWILIO_AUTH_TOKEN: "fixture-twilio-auth-value",
  TWILIO_PHONE_NUMBER: "+1 415 555 0100",
  SMTP_HOST: " smtp.fixture.example ",
  SMTP_PORT: "2525",
  SMTP_USERNAME: "fixture-smtp-user",
  SMTP_PASSWORD: "fixture-smtp-pass-value",
  SMTP_FROM_EMAIL: "alerts@fixture.example",
  SMTP_FROM_NAME: "Fixture Alerts",
  SMTP_IS_SECURE: "TRUE",
  SENDGRID_API_KEY: "fixture-sendgrid-value",
  DISABLE_SIGNUP: "true",
  CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED: "False",
  CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT: "150",
  CLICKHOUSE_DATA_PRUNING_ENABLED: "true",
  CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "85",
  CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT: "070",
  GLOBAL_LLM_PROVIDER_TYPE: "Anthropic",
  GLOBAL_LLM_PROVIDER_NAME: "Fixture LLM",
  GLOBAL_LLM_PROVIDER_DESCRIPTION: "Seeded by the migrate fixture",
  GLOBAL_LLM_PROVIDER_MODEL_NAME: "fixture-model",
  GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME: " fixture-fast-model ",
  GLOBAL_LLM_PROVIDER_API_KEY: "fixture-llm-api-value",
  GLOBAL_RUNNER_KEY: " fixture-global-runner-value ",
  GLOBAL_RUNNER_REPLICAS: "1",
  ONEUPTIME_FIRST_ADMIN_EMAIL: " Admin@Fixture.Example ",
  ONEUPTIME_FIRST_ADMIN_PASSWORD: FIRST_ADMIN_PASSWORD,
  ONEUPTIME_FIRST_ADMIN_NAME: " Fixture Admin ",
  HELP_AND_SUPPORT_SUPPORT_EMAIL: "help@fixture.example",
};

const RUNS = [
  { name: "fresh", settings: FRESH_SETTINGS },
  {
    name: "changed",
    settings: {
      ...FRESH_SETTINGS,
      GLOBAL_LLM_PROVIDER_NAME: "Fixture LLM Renamed",
      GLOBAL_LLM_PROVIDER_API_KEY: "fixture-llm-api-value-2",
      GLOBAL_RUNNER_KEY: "fixture-global-runner-value-2",
    },
  },
  {
    name: "off",
    settings: {
      ...FRESH_SETTINGS,
      GLOBAL_LLM_PROVIDER_TYPE: "",
      GLOBAL_RUNNER_REPLICAS: "0",
    },
  },
];

// The rows each run reads back, in an order that does not change.
const READS = {
  globalConfig: 'SELECT row_to_json(g) AS "row" FROM "GlobalConfig" g',
  llmProviders:
    'SELECT row_to_json(p) AS "row" FROM "LlmProvider" p ORDER BY "_id"',
  runners: 'SELECT row_to_json(r) AS "row" FROM "Runner" r ORDER BY "_id"',
  users: 'SELECT row_to_json(u) AS "row" FROM "User" u ORDER BY "_id"',
  dataMigrations:
    'SELECT row_to_json(d) AS "row" FROM "DataMigrations" d ORDER BY "executedAt", "createdAt", name',
  migrationRuns:
    'SELECT row_to_json(m) AS "row" FROM "MigrationRun" m ORDER BY "startedAt"',
  instanceChangeEvents:
    'SELECT row_to_json(e) AS "row" FROM "InstanceChangeEvent" e ORDER BY "occurredAt"',
  clickhouseSchemaSyncs:
    'SELECT row_to_json(s) AS "row" FROM "ClickhouseSchemaSync" s ORDER BY "syncedAt"',
  instanceEncryptionKeyChecks:
    'SELECT row_to_json(k) AS "row" FROM "InstanceEncryptionKeyCheck" k',
  migrationFailures:
    'SELECT row_to_json(f) AS "row" FROM "MigrationFailure" f ORDER BY "migrationName"',
};

function required(name) {
  const value = process.env[name];
  if (!value) {
    throw new Error(`${name} is not set: it names the datastore to use.`);
  }
  return value;
}

async function withClient(url, work) {
  const client = new Client({ connectionString: url });
  await client.connect();
  try {
    return await work(client);
  } finally {
    await client.end();
  }
}

async function clickhouse(url, query) {
  const target = new URL(url);
  const response = await fetch(`${target.origin}/`, {
    method: "POST",
    headers: {
      "X-ClickHouse-User": decodeURIComponent(target.username || "default"),
      "X-ClickHouse-Key": decodeURIComponent(target.password || ""),
    },
    body: query,
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`ClickHouse refused ${query}: ${text}`);
  }
  return text;
}

function runMigrate(databases, settings) {
  const pg = new URL(databases.pgUrl);
  const ch = new URL(databases.clickhouseUrl);
  const valkey = new URL(databases.valkeyUrl);
  const env = {
    PATH: process.env["PATH"],
    HOME: process.env["HOME"] || os.homedir(),
    NODE_ENV: "production",
    NODE_OPTIONS: "--max-old-space-size=8192",
    TS_NODE_TRANSPILE_ONLY: "1",
    LOG_LEVEL: "INFO",
    HOST: "oneuptime.fixture.example",
    HTTP_PROTOCOL: "https",
    BILLING_ENABLED: "false",
    APP_VERSION: APP_VERSION,
    ONEUPTIME_SECRET: "fixture-oneuptime-secret",
    ENCRYPTION_SECRET: ENCRYPTION_SECRET,
    DATABASE_HOST: pg.hostname,
    DATABASE_PORT: pg.port || "5432",
    DATABASE_USERNAME: decodeURIComponent(pg.username),
    DATABASE_PASSWORD: decodeURIComponent(pg.password),
    DATABASE_NAME: databases.database,
    DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS: "0",
    CLICKHOUSE_HOST: ch.hostname,
    CLICKHOUSE_PORT: ch.port || "8123",
    CLICKHOUSE_USER: decodeURIComponent(ch.username || "default"),
    CLICKHOUSE_PASSWORD: decodeURIComponent(ch.password || ""),
    CLICKHOUSE_DATABASE: databases.database,
    CLICKHOUSE_CLUSTER_NAME: "oneuptime",
    REDIS_HOST: valkey.hostname,
    REDIS_PORT: valkey.port || "6379",
    ...settings,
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
  return `${result.stdout}\n${result.stderr}`;
}

// The messages of the steps after the schema, which the Rust tests compare.
const KEPT_MESSAGE =
  /ENCRYPTION_SECRET|InstanceEncryptionKeyCheck|UpdateGlobalConfigFromEnv|ClickHouse page|startup migration|LLM provider|global Runner|GLOBAL_RUNNER|admin account|Master Admin|setup link|setup token|Migrate failed|distributed DDL|MigratedBy|data migration lock|No data migration/i;

// The progress of every other data migration, which the baseline records.
const OTHER_DATA_MIGRATION =
  /^(INFO|DEBUG) (Applying|Applied) data migration (?!UpdateGlobalConfigFromEnv)/;

// The logger's timestamp, which changes from one run to the next.
const TIMESTAMP = /^\d{4}-\d{2}-\d{2}T[\d:.]+Z /;

// What the run logged of those steps, one message a line, without the
// logger's decoration.
function messagesOf(output) {
  const messages = [];
  for (const line of output.split("\n")) {
    let text = line.trim();
    try {
      const entry = JSON.parse(text);
      const body = entry.body || entry.message || entry.msg;
      text =
        typeof body === "string"
          ? `${entry.severityText || entry.level || ""} ${body}`
          : "";
    } catch {
      text = text.replace(TIMESTAMP, "");
    }
    if (KEPT_MESSAGE.test(text) && !OTHER_DATA_MIGRATION.test(text)) {
      messages.push(text);
    }
  }
  return messages;
}

/*
 * The rows, less the data migrations the baseline records: their names, in
 * the order they ran (in the first run only, as no later one adds any), and
 * the rows of those the migrate job writes itself.
 */
function trimmed(rows, isFirstRun) {
  const names = rows.dataMigrations.map((row) => {
    return row.name;
  });
  const trimmedRows = {
    ...rows,
    dataMigrations: rows.dataMigrations.filter((row) => {
      return (
        row.name.startsWith("MigratedBy:") ||
        row.name === "UpdateGlobalConfigFromEnv"
      );
    }),
    dataMigrationCount: names.length,
  };
  if (isFirstRun) {
    trimmedRows.dataMigrationNames = names;
  }
  return trimmedRows;
}

async function readRows(pgUrl) {
  return await withClient(pgUrl, async (client) => {
    const rows = {};
    for (const [name, query] of Object.entries(READS)) {
      rows[name] = (await client.query(query)).rows.map((row) => {
        return row.row;
      });
    }
    return rows;
  });
}

async function main() {
  const adminUrl = required("OU_TEST_PG_URL");
  const clickhouseUrl = required("OU_TEST_CLICKHOUSE_URL");
  const valkeyUrl = required("OU_TEST_VALKEY_URL");
  const database = `ou_migrate_fixture_${crypto.randomBytes(6).toString("hex")}`;
  const pgUrl = new URL(adminUrl);
  pgUrl.pathname = `/${database}`;
  const databases = {
    database,
    pgUrl: pgUrl.toString(),
    clickhouseUrl,
    valkeyUrl,
  };

  await withClient(adminUrl, (client) => {
    return client.query(`CREATE DATABASE "${database}"`);
  });

  const runs = [];
  try {
    for (const run of RUNS) {
      const output = runMigrate(databases, run.settings);
      runs.push({
        name: run.name,
        settings: run.settings,
        messages: messagesOf(output),
        rows: trimmed(await readRows(databases.pgUrl), runs.length === 0),
      });
    }
  } finally {
    await withClient(adminUrl, (client) => {
      return client.query(`DROP DATABASE IF EXISTS "${database}" WITH (FORCE)`);
    });
    await clickhouse(
      clickhouseUrl,
      `DROP DATABASE IF EXISTS \`${database}\` SYNC`,
    );
  }

  const fixture = {
    generatedBy: "Scripts/RustCodegen/GenerateMigrateFixtures.js",
    appVersion: APP_VERSION,
    encryptionSecret: ENCRYPTION_SECRET,
    firstAdminPassword: FIRST_ADMIN_PASSWORD,
    accountsUrl: "https://oneuptime.fixture.example/accounts",
    runs,
  };
  fs.mkdirSync(path.dirname(FIXTURE), { recursive: true });
  fs.writeFileSync(FIXTURE, `${JSON.stringify(fixture, null, 2)}\n`);
  // eslint-disable-next-line no-console
  console.log(`wrote ${path.relative(REPO_ROOT, FIXTURE)}`);
}

main().catch((err) => {
  // eslint-disable-next-line no-console
  console.error(err);
  process.exit(1);
});
