// npm run generate-postgres-migration: TypeORM's migration:generate, less the
// drops the release before still needs (#12888).
//
//   node Scripts/Postgres/GenerateMigration.js migration:generate <path> -d <data source> [--contract]
//
// The arguments but --contract are TypeORM's CLI's. It runs it with column
// renames off (TypeOrmWithoutRenames.js), then takes out of the migration it
// wrote every column drop (with the drops of the column's indexes and
// constraints) and records them in Scripts/Postgres/DeferredDrops.json, as
// unused since the release after VERSION. A NOT NULL column with no default
// is made nullable instead, since this release's inserts leave it out. If
// nothing else is left, it removes the file.
//
// --contract writes the drops DeferredDrops.json holds whose major version
// has come (VERSION's), marked // contract: unused since <release>, and takes
// them off the file: what the CI check of migrations
// (Tests/Ops/SchemaMigrationContracts) asks of a migration that drops them.
//
// Docs/migrations/README.md says how a release stops using a column.

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const { contractProblemsOf, versionNumbers } = require("./MigrationContract");
const {
  REGISTRY,
  REGISTRY_NAME,
  readRegistry,
  writeRegistry,
  queryStatementsOf,
  deferDrops,
  columnName,
  whenItMayGo,
} = require("./DeferredDrops");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

/*
 * TypeORM's CLI, with ts-node for the models and no column renames. Its
 * schema reflection reads every column in one slow query, which the slow
 * query log would print in full: off, as in CheckSchemaDrift.sh.
 */
const runTypeOrm = (args) => {
  const result = spawnSync(
    process.execPath,
    [
      "--require",
      "ts-node/register",
      "--require",
      path.join(__dirname, "TypeOrmWithoutRenames.js"),
      path.join(REPO_ROOT, "node_modules", "typeorm", "cli.js"),
    ].concat(args),
    {
      cwd: REPO_ROOT,
      stdio: "inherit",
      env: Object.assign({}, process.env, {
        DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS: "0",
      }),
    },
  );

  if (result.error) {
    throw result.error;
  }

  return result.status === null ? 1 : result.status;
};

/*
 * Runs it: argv as the script takes it; tools for tests (runTypeOrm,
 * registry, version, log). Returns the exit status.
 */
const run = (argv, tools) => {
  const given = tools || {};
  const log =
    given.log ||
    ((line) => {
      process.stdout.write(`${line}\n`);
    });
  const registryFile = given.registry || REGISTRY;
  const contract = argv.indexOf("--contract") !== -1;
  const args = argv.filter((arg) => {
    return arg !== "--contract";
  });
  const at = args.indexOf("migration:generate");

  if (at === -1 || !args[at + 1]) {
    log(
      "Usage: node Scripts/Postgres/GenerateMigration.js migration:generate <path> -d <data source> [--contract]",
    );
    return 64;
  }

  if (args.indexOf("--check") !== -1 || args.indexOf("--ch") !== -1) {
    log(
      "For --check, run npm run check-postgres-schema-drift: it accepts the drops left for a later major version.",
    );
    return 64;
  }

  const version =
    given.version ||
    fs.readFileSync(path.join(REPO_ROOT, "VERSION"), "utf8").trim();

  if (!versionNumbers(version)) {
    log(`VERSION says "${version}", which is no release.`);
    return 1;
  }

  // Read before TypeORM runs, so a broken file stops it before it writes.
  let registry;

  try {
    registry = readRegistry(registryFile);
  } catch (error) {
    log(`ERROR: ${error.message}`);
    return 1;
  }

  const directory = path.resolve(REPO_ROOT, path.dirname(args[at + 1]));
  const before = new Set(fs.readdirSync(directory));
  const status = (given.runTypeOrm || runTypeOrm)(args);

  if (status !== 0) {
    return status;
  }

  const created = fs.readdirSync(directory).filter((file) => {
    return !before.has(file) && /\.ts$/.test(file);
  });

  // --dryrun prints and writes nothing: nothing to take out.
  if (created.length === 0) {
    return 0;
  }

  if (created.length > 1) {
    log(
      `ERROR: TypeORM wrote more than one file (${created.join(", ")}): nothing was taken out of them.`,
    );
    return 1;
  }

  const file = path.join(directory, created[0]);
  const result = deferDrops(fs.readFileSync(file, "utf8"), registry, {
    version: version,
    contract: contract,
  });
  const relative = path.relative(REPO_ROOT, file);

  if (
    result.deferred.length > 0 ||
    result.contracted.length > 0 ||
    JSON.stringify(result.registry) !== JSON.stringify(registry)
  ) {
    writeRegistry(result.registry, registryFile);
  }

  log("");

  for (const entry of result.deferred) {
    log(
      `Left out: the drop of ${columnName(entry)}, which the release before still reads and writes. It stays in the database, and ${REGISTRY_NAME} holds the drop: ${whenItMayGo(entry)}, with npm run generate-postgres-migration -- --contract.`,
    );
    if (entry.madeNullable) {
      log(
        `  ${columnName(entry)} is NOT NULL with no default, and this release's inserts leave it out: the migration makes it nullable.`,
      );
    }
  }

  if (result.stillDeferred.length > 0) {
    log(
      `Left out again, for a later major version (${REGISTRY_NAME}): ${result.stillDeferred.map(columnName).join(", ")}.`,
    );
  }

  for (const entry of result.waiting) {
    log(
      `Not yet: ${columnName(entry)} is ${whenItMayGo(entry)}, and VERSION is ${version}.`,
    );
  }

  if (result.contracted.length > 0) {
    log(
      `Dropped, and taken off ${REGISTRY_NAME}: ${result.contracted.map(columnName).join(", ")}. The migration is marked // contract: unused since ${result.marker}.`,
    );
  }

  if (contract && result.contracted.length === 0) {
    log(
      `No drop in ${REGISTRY_NAME} may go in ${versionNumbers(version)[0]}.x.`,
    );
  }

  if (result.source === null) {
    fs.unlinkSync(file);
    log(
      `Nothing else changed, so ${relative} is not kept: there is no migration to write.`,
    );
    return result.deferred.length > 0 ? 0 : 1;
  }

  fs.writeFileSync(file, result.source);

  // Columns left for later in a table that gets new ones: a rename, perhaps.
  const added = queryStatementsOf(result.source).up.reduce(
    (found, statement) => {
      const add = /^ALTER TABLE "([^"]+)" ADD "([^"]+)"/.exec(statement);

      if (add) {
        found[add[1]] = (found[add[1]] || []).concat([`"${add[2]}"`]);
      }

      return found;
    },
    {},
  );

  for (const table of Object.keys(added)) {
    const kept = result.deferred.filter((entry) => {
      return entry.table === table;
    });

    if (kept.length > 0) {
      log(
        `  "${table}" gets ${added[table].join(", ")}, and keeps ${kept.map((entry) => `"${entry.column}"`).join(", ")} for the release before. If a new column takes over from an old one, copy the values over in this migration, and have this release write both until the old one goes (Docs/migrations/README.md, "The release before keeps working").`,
      );
    }
  }

  for (const problem of contractProblemsOf(result.source, version)) {
    log(`Tests/Ops/SchemaMigrationContracts fails ${relative}: it ${problem}`);
  }

  return 0;
};

module.exports = { run };

if (require.main === module) {
  process.exitCode = run(process.argv.slice(2));
}
