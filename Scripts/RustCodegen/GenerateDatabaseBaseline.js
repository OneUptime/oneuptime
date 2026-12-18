#!/usr/bin/env node
"use strict";

/*
 * Helpers and PostgreSQL schema verifier for the frozen Rust database baseline
 * (`rust/crates/ou-db-pg/baseline/` and `rust/crates/ou-db-ch/baseline/`).
 *
 *   node Scripts/RustCodegen/GenerateDatabaseBaseline.js --compare-postgres <pg_dump file>
 *       # exit 1 unless the schema in that dump (of a database `oneuptime
 *       # migrate` made) matches the frozen baseline, ignoring Rust's own
 *       # `ou_` tables and indexes.
 *
 * The baseline is frozen at the final Node/TypeORM release (#13843). All new
 * schema changes are authored as Rust `SqlMigration` entries registered in
 * `rust/crates/ou-db-pg/src/rust_migrations.rs` (`rust_schema_migrations()`)
 * and tracked in `ou_schema_migrations`. See `Docs/migrations/README.md`.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "../..");
const PG_BASELINE_DIR = path.join(REPO_ROOT, "rust/crates/ou-db-pg/baseline");

const CLICKHOUSE_DATABASE = "oneuptime";
const CLICKHOUSE_CLUSTER = "oneuptime";

/*
 * Data migrations the baseline leaves to run on the server itself: none.
 * UpdateGlobalConfigFromEnv, whose effect depends on the configuration a
 * server starts with, is recorded like every other: `oneuptime migrate`
 * writes what it writes from the server's configuration into the
 * GlobalConfig row it seeds (crates/ou-setup).
 */
const PENDING_IN_RUST = [];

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

/*
 * Exit 1 unless the database in `dumpFile` (pg_dump --schema-only of a
 * database `oneuptime migrate` made) has the committed frozen baseline's schema.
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
      "The database oneuptime migrate made matches the frozen PostgreSQL baseline.",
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
      "The database oneuptime migrate made does not match the frozen baseline (- baseline, + database):",
      ...differences,
    ].join("\n"),
  );
  process.exit(1);
}

function main() {
  const compareAt = process.argv.indexOf("--compare-postgres");
  if (compareAt !== -1 && process.argv[compareAt + 1]) {
    comparePostgres(process.argv[compareAt + 1]);
    return;
  }

  // eslint-disable-next-line no-console
  console.error(
    [
      "The Rust database baseline (rust/crates/ou-db-pg/baseline and rust/crates/ou-db-ch/baseline) is frozen.",
      "Make new PostgreSQL schema changes as Rust SqlMigration entries in rust/bins/oneuptime/src/migrate.rs (ou_schema_migrations),",
      "and update Schema IR via `oneuptime generate schema-unpack` / `schema-pack` / `schema-validate` / `all`.",
      "See Docs/migrations/README.md for details, or pass `--compare-postgres <pg_dump file>` to verify the baseline.",
    ].join("\n"),
  );
  process.exit(1);
}

module.exports = {
  cleanPostgresSchema,
  withoutRustOwnObjects,
  templateClickhouseStatement,
  clickhouseOrder,
  PENDING_IN_RUST,
};

if (require.main === module) {
  main();
}
