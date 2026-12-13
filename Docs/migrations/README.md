# Database migrations

How to change OneUptime's databases. Postgres holds the product's records, and its schema migrations are generated from the models. ClickHouse holds telemetry, and its migrations are written by hand. Read this before you change a model in `packages/Common/Models/DatabaseModels` or `packages/Common/Models/AnalyticsModels`, or write a migration.

## Postgres schema migrations

A change to a Postgres model needs a schema migration in [`packages/Common/Server/Infrastructure/Postgres/SchemaMigrations`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations). Registered migrations run when the app starts.

1. **Generate it; never write it by hand.** From the repository root, with the local database running:

   ```bash
   npm run generate-postgres-migration
   ```

   TypeORM compares the models with the local database and writes a `<number>-MigrationName.ts` with what it takes to make them match. It leaves out the drop of a column that comes off a model, which the release before still uses, and records it for a later major version ([The release before keeps working](#the-release-before-keeps-working)).

2. **Name and number it.** Rename the file and the class to say what the migration does, numbered after the last migration in `Index.ts`: `1809110968240-AddServerSetupChoices.ts`, holding `AddServerSetupChoices1809110968240`.

3. **Register it.** Import the class at the top of [`SchemaMigrations/Index.ts`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts) and append it to the default export array. A migration that is not registered never runs.

4. **Check for drift.**

   ```bash
   npm run check-postgres-schema-drift
   ```

   It applies every registered migration to the database, then generates a migration from the result. Anything it can still generate is drift - a model change with no migration, or a migration that is not registered - and it prints the missing statements. It reads `config.env`, so locally it needs no arguments. CI's "Postgres Schema Drift" workflow runs the same check against an empty database and fails on any drift. The drops left for a later major version are not drift: the check accepts what [`Scripts/Postgres/DeferredDrops.json`](../../Scripts/Postgres/DeferredDrops.json) lists, and fails on a drop it lists that the schema no longer has to make.

### The release before keeps working

The release before a migration runs on the schema the migration leaves. During a Helm rollout its pods keep serving until the new ones replace them, and after a rollback (`helm rollback`) it runs there until a backup is restored. TypeORM's inserts name every column of a model, and its reads every column they select. So when a column the release before still maps is gone or renamed, its writes to that table fail ("column ... does not exist") until the column is back. 14.0.85 dropped four `Project` columns in the release that stopped using them, so the release before could not create a project. A migration expands, and a later major version contracts:

- **A release that stops using a column keeps it**, nullable or with a default. Take it off the model and run `npm run generate-postgres-migration`. The generator leaves out the drop, with the drops of the column's indexes and foreign keys. A `NOT NULL` column with no default becomes nullable instead, since this release's inserts leave it out. The drop goes into [`Scripts/Postgres/DeferredDrops.json`](../../Scripts/Postgres/DeferredDrops.json), unused since the release after `VERSION`. Commit that file with the model.
- **A later major version drops it.** Any release of the major version before may upgrade straight to a new one, and runs on its schema during the rollout. So a migration of 20.x drops only what nothing has used since 19.0.0, or since a release of 18.x. Once `VERSION` is at that major version, `npm run generate-postgres-migration -- --contract` writes the drops whose time has come, with a `// contract: unused since <release>` comment, and takes them off the file.
- **A renamed column is a new one.** The release that adds it writes both, and a later major version drops the old one. The generator writes no rename: where TypeORM would write one, it adds the new column and leaves the old one. If the new column takes over from the old one, copy the values over in the same migration.
- **A changed type is a new column too**, unless the release before reads and writes the new type as it did the old one: a `character varying` made no shorter, `text`, or a `uuid` made `text`. Change those in place (`ALTER COLUMN ... TYPE`), at the cost [Rewrites and scans](#rewrites-and-scans-of-existing-tables) gives. TypeORM writes a change of type or length as a drop and an add, which also empties the column: rewrite it.
- **A table** stays when its model goes ([Dropping a table](#dropping-a-table)).

[`SchemaMigrationContracts`](../../Tests/Ops/SchemaMigrationContracts.test.js) fails a new migration whose `up()` drops or renames a column or table, recreates a column, or changes a column's type in a way the release before cannot read or write, on a table it does not create. A `// contract: unused since <release>` comment lets the drops through when that release is the first of the major version before the one `VERSION` names, or older. The migrations numbered up to `1809189510000` shipped before the rule, so it does not check them.

Each release is held to it as a whole too: `test-previous-release-on-new-schema` ([`release.yml`](../../.github/workflows/release.yml)) runs the release before's smoke specs on a database the release has migrated, and the release is not tagged until they pass ([RELEASING.md](../../RELEASING.md#when-the-release-run-fails)).

### Indexes and foreign keys on existing tables

A migration holds every lock it takes until it commits, and what the generator writes for a table that already holds data blocks that table's writers for as long as the statement scans it:

- `CREATE INDEX ...` holds SHARE on the table for the whole build.
- `ALTER TABLE ... ADD CONSTRAINT ... FOREIGN KEY ...` holds SHARE ROW EXCLUSIVE on both tables while it checks every row.

On a table like "Monitor", which every probe result, heartbeat and cron tick writes, that is an outage. Move those statements into a migration of their own with `public transaction: boolean = false;`, and pass each one, exactly as generated, to [`OnlineDdl`](../../packages/Common/Server/Infrastructure/Postgres/OnlineDdl.ts):

```ts
await OnlineDdl.createIndex(queryRunner, `CREATE INDEX "IDX_..." ON "Monitor" (...)`);
await OnlineDdl.addForeignKey(
  queryRunner,
  `ALTER TABLE "Monitor" ADD CONSTRAINT "FK_..." FOREIGN KEY (...) REFERENCES "User"(...)`,
);
```

`createIndex` builds the index `CONCURRENTLY`, and `addForeignKey` adds the key `NOT VALID` and validates it separately. Neither blocks reads or writes, and the names and definitions stay the generated ones, so the drift check still matches. A table created in the same migration is empty and needs none of this. [`SchemaMigrationsOnlineDdl`](../../packages/Common/Tests/Server/Infrastructure/Postgres/SchemaMigrationsOnlineDdl.test.ts) fails a new migration that skips it.

An index dropped from an existing table goes the same way: ``OnlineDdl.dropIndex(queryRunner, `DROP INDEX "public"."IDX_..."`)`` drops it `CONCURRENTLY`, so the table's readers and writers don't queue behind it. A plain `DROP INDEX`, which the generator writes when an `@Index` comes off a model, takes ACCESS EXCLUSIVE on the table: no reads or writes while it waits for the lock, and none until the migration commits. `SchemaMigrationsOnlineDdl` fails a new migration whose `up()` has one, unless the same migration locks that table anyway: the generator drops an index before the `ALTER TABLE` that drops or changes its column, which takes the same lock in the same transaction. It reads the table from the `CREATE INDEX` of that name, in the migration's own `down()` or in an earlier migration. It also fails a new migration that hands a statement to `OnlineDdl`, or runs one `CONCURRENTLY`, in an `up()` without `transaction = false`: in a transaction, `dropIndex` falls back to a plain `DROP INDEX`. TypeORM reverts a migration inside a transaction whatever its `transaction` says, and no index can be built online there, so a `down()` that builds the index again keeps the generated `CREATE INDEX`. Check its columns: for an index of several, the generator writes them in the table's column order, not the index's ([`1809151100000-DropNetworkDeviceLastSeenAtAndProjectIdIndexes`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809151100000-DropNetworkDeviceLastSeenAtAndProjectIdIndexes.ts) puts them back in order).

### Changing a foreign key's ON DELETE

When a relation's `onDelete` changes (CASCADE to SET NULL, say), the generator writes a `DROP CONSTRAINT` and an `ADD CONSTRAINT` of the same name. Run apart, they leave the table without the key for a moment: a parent deleted then leaves a child pointing at nothing, and the new key's validation fails on that row at every run of the migration after it. Leave the `DROP` out and pass the generated `ADD`, exactly as generated, to `OnlineDdl.replaceForeignKey`, in a migration with `public transaction: boolean = false;`:

```ts
await OnlineDdl.replaceForeignKey(
  queryRunner,
  `ALTER TABLE "UserOnCallLog" ADD CONSTRAINT "FK_..." FOREIGN KEY ("onCallDutyScheduleId") REFERENCES "OnCallDutyPolicySchedule"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
);
```

It drops the old key and adds the new one `NOT VALID` in one statement, then validates it as `addForeignKey` does. That statement holds ACCESS EXCLUSIVE on both tables (dropping a key drops its triggers on the table it references) for an instant, with no scan, and its wait is bounded by the migration's lock wait. A key that already does what the statement says is not swapped again, and one a stopped run left `NOT VALID` is validated. `down()` keeps the generated `DROP` and `ADD`. `SchemaMigrationsOnlineDdl` reads the statement handed to it as online. [`1809182510000-KeepOnCallHistoryWhenItsSettingsAreDeleted`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809182510000-KeepOnCallHistoryWhenItsSettingsAreDeleted.ts) changes fifteen keys this way, and its Postgres test deletes the rows they reference.

### Rewrites and scans of existing tables

Some `ALTER TABLE` forms take ACCESS EXCLUSIVE on a table and then rewrite every row, or read every row to check it, before they let go. A migration keeps that lock until it commits, so on a large table each one is an outage for as long as the rewrite or scan takes. `SchemaMigrationsOnlineDdl` fails a new migration whose `up()` runs one on a table it doesn't create itself (#12731):

- **`ALTER COLUMN "c" TYPE ...`** rewrites the table. The exception is a binary-compatible change: a `character varying` made no shorter, or turned into `text`. A `character varying` made shorter, or `text` given a limit, is rewritten too, with every value checked against the new length. A `USING` that only casts the column to its new type (`USING "c"::text`) costs what the type change costs; any other `USING` rewrites. The check reads the old type from `down()`, which changes it back, so write `down()` as the generator does. Instead, add a column of the new type, fill it in batches in a data migration, and move over to it.
- **`ALTER COLUMN "c" SET NOT NULL`** reads every row. Instead:
  1. Add `CHECK ("c" IS NOT NULL) NOT VALID`.
  2. In a migration with `public transaction: boolean = false;`, run `VALIDATE CONSTRAINT` on it. That takes SHARE UPDATE EXCLUSIVE, which no read or write waits for.
  3. `SET NOT NULL` then skips its scan. Name it as an exception (below), with `validatedNotNullCheck`.
- **`ADD CONSTRAINT ... CHECK (...)`** reads every row. Add it `NOT VALID` and validate it as above.
- **`ADD CONSTRAINT ... UNIQUE`** (or `PRIMARY KEY`, `EXCLUDE`) builds its index under the lock. Build the unique index online first by passing its `CREATE UNIQUE INDEX` to `OnlineDdl.createIndex`, then run `ADD CONSTRAINT ... UNIQUE USING INDEX "..."`, which takes it as it is. A `PRIMARY KEY` does the same, but its columns must already be `NOT NULL`, or Postgres reads every row to set them. An `EXCLUDE` constraint can't take an existing index, so it has no online form.
- **A column added with a default worked out row by row** rewrites the table: `gen_random_uuid()`, `uuid_generate_v4()`, `clock_timestamp()`, `random()`, a `serial`, an identity, a stored generated column. A constant or `now()` is kept once in the catalogue and rewrites nothing. Add the column with one of those, or none, and fill the existing rows in batches in a data migration.

A deliberate exception goes in the test's `ALLOWED` list. Each entry gives the migration, the statement, the reason by name (`ALLOWED_REASONS`: `smallTable`, `binaryCompatibleType`, `validatedNotNullCheck`) and a sentence of why. An entry that no longer matches a statement the check flags fails, so none outlives its migration.

### Dropping a table

The release that stops using a table takes its model away and leaves the table, which the release before still reads and writes. The generator writes no drop for an entity that is gone, so nothing else is needed then. A later major version drops the table, as it drops a column ([The release before keeps working](#the-release-before-keeps-working)).

A table that goes takes its foreign keys with it, and a key's triggers live on the table it references too. So `DROP TABLE` takes ACCESS EXCLUSIVE on every table its keys point at, `"User"` and `"Project"` included, until its migration commits. Drop such tables in an ordinary migration, all of them in one statement (`DROP TABLE IF EXISTS "A", "B"`), with nothing else in it: SchemaMigrationRunner bounds the wait for those locks and tries again in the gaps, and the migration holds them only for the instant the drop takes. Write that drop by hand, with a `// contract: unused since <release>` comment and a `down()` that makes the tables again as the last migrations left them. A data migration that still reads the tables runs after it: make it work without them, or show it has nothing left to do. [`1809182470000-DropGreenlockTables`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809182470000-DropGreenlockTables.ts) does all of this, and its Postgres test shows the bounded wait behind a reader of `"User"`.

### Storage parameters

TypeORM doesn't model a table's storage parameters (`fillfactor`, the `autovacuum_*` settings), so a migration that sets them is written by hand, and the drift check can't catch a change to it: pin its statements in a test. `ALTER TABLE ... SET (...)` of these takes SHARE UPDATE EXCLUSIVE, which no read or write waits for, and rewrites nothing, so it runs in an ordinary migration ([`1809151200000-SetMonitorProbeAndNetworkDeviceFillfactor`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809151200000-SetMonitorProbeAndNetworkDeviceFillfactor.ts)).

A `fillfactor` below 100 helps only updates that change no indexed column, and only as far as the page has room for the new row versions while the statement runs: the rows a statement replaces aren't dead until it commits. So one statement that rewrites every row on a page needs half the page free, and most of its rows leave the page anyway. Spread such writes over several statements instead, as the interface refresh does ([`1809164000000-SetNetworkInterfaceFillfactor`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809164000000-SetNetworkInterfaceFillfactor.ts)), and measure: read `n_tup_hot_upd` from `pg_stat_user_tables` after `pg_stat_force_next_flush()`, on a one-connection DataSource ([`NetworkInterfaceWritesPostgres`](../../packages/Common/Tests/Server/Services/NetworkInterfaceWritesPostgres.test.ts)).

A timestamp that is rewritten all the time, such as a "last seen" a poll refreshes, keeps every update of its row from being HOT for as long as any index names it, in its columns, an expression or its predicate. When a read needs an index by it, index a coarse copy that moves far less often instead, and check the exact column on the row: `NetworkEndpoint.coarseLastSeenAt` follows `lastSeenAt` a day at a time, and the age-out narrows by it ([`1809173100000-SwapNetworkEndpointLastSeenIndexes`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809173100000-SwapNetworkEndpointLastSeenIndexes.ts), [`NetworkEndpointWritesPostgres`](../../packages/Common/Tests/Server/Services/NetworkEndpointWritesPostgres.test.ts)).

### Migrations that change permission rows

A migration that deletes, changes or inserts rows of the tables a member's or an API key's permissions are read from (`TeamMember`, `TeamPermission`, `ApiKeyPermission`, `CustomRolePermission` and their label join tables) writes Postgres directly, so it rebuilds nobody's cached permissions. Each member's permission set in a project is kept in Redis for up to a day and served from there, so without the step below a member keeps a permission the migration took away until something else rebuilds their set.

1. **Add its class name to the end of [`PERMISSION_ROW_MIGRATIONS`](../../packages/Common/Server/Infrastructure/Postgres/PermissionRowMigrations.ts).** Every member's set is cached with the number of the newest migration listed there, and a set cached with an older number is read as missing, deleted and rebuilt from the rows as they are. So every server reads each member's set again once, the first time it is asked for it, with no step after the migrations and nothing done in Redis. [`PermissionRowMigrationsGuard`](../../packages/Common/Tests/Server/Infrastructure/Postgres/PermissionRowMigrationsGuard.test.ts) fails until the migration is listed. API keys need nothing: each process keeps a key's rows for a minute at most.
2. **Retiring a permission** (it stops being offered: `isAssignableToTenant: false` in its row, in `Types/PermissionHelper.ts`) takes its rows away in a schema migration, so the servers of the release that stops offering it start only once the rows are gone (`SchemaMigrationWait`). Copy [`1809178600000-RemovePermissionsThatGrantNothing`](../../packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/1809178600000-RemovePermissionsThatGrantNothing.ts): it counts `CustomRole.permissionCount` again for the roles that hold one, then deletes the rows from `TeamPermission`, `ApiKeyPermission` and `CustomRolePermission`, with the permissions written out in the migration. Copy its `...Migration` and opt-in `...Postgres` tests too, wire the Postgres one into the Postgres Schema Drift workflow, and add the permissions to the migrations [`TenantPermissionProblem`](../../packages/Common/Tests/Types/Team/TenantPermissionProblem.test.ts) checks every retired permission against.

### Tests

Migration tests live in [`packages/Common/Tests/Server/Infrastructure/Postgres`](../../packages/Common/Tests/Server/Infrastructure/Postgres). A `<Name>Migration.test.ts` checks a migration's statements against the model and its place in `Index.ts`. A `<Name>Postgres.test.ts` runs it against a real Postgres; its header names the environment variable that opts in.

## ClickHouse and data migrations

Hand-written migrations live in [`packages/App/FeatureSet/Workers/DataMigrations`](../../packages/App/FeatureSet/Workers/DataMigrations): ClickHouse schema and data changes, and Postgres data changes such as backfills. Each is a class that extends `DataMigrationBase` with `migrate()` and `rollback()`, registered by adding an instance to that folder's `Index.ts`, in the order it must run. Each runs once and is recorded. The runner stops at the first migration that fails, so a broken one holds back every migration after it.

- **Most ClickHouse model changes need no migration.** On every boot, [`TableManegement.ts`](../../packages/App/FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement.ts) creates new tables and materialized views from the models, and adds missing columns, skip indexes and projections to existing tables. Write a migration for what it cannot do: change a column's type, change a sort or partition key (which means dropping and recreating the table), backfill data, or build an index over the parts already on disk.
- **Safe to run twice.** Under Docker Compose, and with the Helm chart's `migrate.enabled: false`, several processes run migrations on boot. They take turns, since the data-migration loop holds a Postgres advisory lock (`Workers/Utils/DataMigration.ts`), but a migration that fails partway is run again from the start, and a ClickHouse statement can outlive the process that sent it. So make each step safe to repeat.
- **Check before you change.** Use `ClickHouseMigrationUtil` to look up what exists, so a migration does nothing on an install whose tables never existed. A migration of single-node DDL returns `false` from `runsInClusterMode()`; a cluster-aware one names its tables with `getStorageTableName` and `onClusterClause` (`Common/Server/Utils/AnalyticsDatabase/ClusterConfig`).
- **Don't hold up the upgrade.** Queue a long ClickHouse mutation to run in the background instead of waiting for it, as `MaterializeAttributeValuesIndex.ts` does.

Their tests live in [`packages/App/Tests/Workers/DataMigrations`](../../packages/App/Tests/Workers/DataMigrations); a `<Name>Clickhouse.test.ts` runs a migration against a real ClickHouse.

## The Rust rewrite's database baseline

The Rust server (`rust/`, [#13706](https://github.com/OneUptime/oneuptime/issues/13706)) runs on the same PostgreSQL and ClickHouse as the Node release. `oneuptime migrate` does not apply the migrations above one by one: it builds a new installation from a baseline, which is what the Node release's own migrate job leaves in an empty PostgreSQL and ClickHouse.

- [`rust/crates/ou-db-pg/baseline`](../../rust/crates/ou-db-pg/baseline): the PostgreSQL schema (`schema.sql`), the TypeORM migrations it holds (`typeorm_migrations.tsv`, written to `migrations` so the Node release can take over a database Rust built without running them again), the data migrations it is done with (`data_migrations.txt`, written to `DataMigrations`) and the `GlobalConfig` row (`global_config.json`).
- [`rust/crates/ou-db-ch/baseline`](../../rust/crates/ou-db-ch/baseline): every ClickHouse table and materialized view, created `ON CLUSTER` in `CLICKHOUSE_DATABASE` on `CLICKHOUSE_CLUSTER_NAME`.

**Regenerate it with a migration.** A new schema migration, data migration or ClickHouse model changes what the Node migrate job leaves, so change the baseline in the same pull request. With Docker running, from the repository root:

```bash
npm run generate-rust-baseline
```

It runs `packages/App/Migrate.ts` against throwaway PostgreSQL, ClickHouse and Valkey containers and writes the five files. CI's "Rust Database Baseline" workflow runs it with `--check` on pull requests that change the Node release's migrations or ClickHouse models, and every night, and fails until the committed baseline is what the job made. "Rust Test" runs `oneuptime migrate` on an empty database and compares its `pg_dump` with the baseline (`--compare-postgres`).

**What `oneuptime migrate` does with an existing database.** It applies the baseline only to an empty database, in chunks it can take up again where an interrupted run stopped (`ou_baseline_progress`). A database the Node release migrated must already hold every migration in the baseline: one an older release migrated is refused with the migrations it lacks, and is migrated by running the Node release's migrate job of this version first. Migrations newer than the baseline are reported and left alone. It refuses an upgrade that skips a major version, as the Node release does (`--allow-major-skip` or `ONEUPTIME_ALLOW_MAJOR_SKIP=true` to override). The Rust server's own schema changes, once there are any, are `SqlMigration`s recorded in `ou_schema_migrations`, under the same advisory lock as the Node release's schema migrations. Tables whose names start with `ou_` are the Rust server's own (`ou_jobs`, `ou_job_dead_letters`, `ou_cron_leases`, `ou_schema_migrations`); the Node release ignores them.

**What `oneuptime migrate` does after the schema.** What the Node release's migrate job does next, in its order, writing the rows it writes ([`rust/crates/ou-setup`](../../rust/crates/ou-setup)): it checks `ENCRYPTION_SECRET` against the key the database records (`InstanceEncryptionKeyCheck`), syncs the ClickHouse tables, runs the data migrations it runs itself, and then the startup migrations (the global LLM provider, the bundled global Runner, help and support, the first admin), each kind under the Node release's advisory lock. It records the run in `MigrationRun`, the schema migrations that ran in `InstanceChangeEvent`, the ClickHouse sync in `ClickhouseSchemaSync` and what failed in `MigrationFailure`, where OneUptime Health reads them. `UpdateGlobalConfigFromEnv`, the data migration that copies the server's mail and Twilio settings into `GlobalConfig`, comes with the baseline: a new database's row holds what it writes from this server's configuration. A database an earlier `oneuptime migrate` made without it gets it from the data migration step, and a setting it refuses (an `SMTP_HOST` that is no host name) stops the run until it is fixed, as it does the Node release's. [`rust/crates/ou-setup/fixtures/node_migrate.json`](../../rust/crates/ou-setup/fixtures/node_migrate.json) holds what the Node release's job writes, for the Rust tests to compare with: regenerate it with `node Scripts/RustCodegen/GenerateMigrateFixtures.js` (it reads the test datastores' `OU_TEST_*` settings) when those steps change.
