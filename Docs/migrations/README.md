# Database migrations

How to change OneUptime's databases. PostgreSQL holds the product's operational records, ClickHouse holds telemetry, and the Rust Schema IR (`rust/schema-ir/`, crate `ou-schema-ir`) is the single source of truth for both models and derived artifacts. Read this before you change a schema model or write a SQL migration.

## Frozen baseline and Rust SQL migrations

The committed database baseline is **frozen** at the final Node/TypeORM release:

- [`rust/crates/ou-db-pg/baseline`](../../rust/crates/ou-db-pg/baseline): PostgreSQL schema (`schema.sql`), historical TypeORM migration list (`typeorm_migrations.tsv`), what those migrations take away from the releases before them (`typeorm_migrations_take_away.json`, which `npm run rollback` and `oneuptime rollback` read), embedded historical TypeORM schema bridge (`typeorm_bridge.json.gz`, covering all 1,387 post-initial TypeORM migrations up to `18.7.0`), historical data migration markers (`data_migrations.txt`), and default `GlobalConfig` seed (`global_config.json`).
- [`rust/crates/ou-db-pg/migrations`](../../rust/crates/ou-db-pg/migrations): idempotent SQL migrations, starting with the two post-18.7.0 bridge migrations that combine with `typeorm_bridge.json.gz` (and the custom dynamic schema handlers in `ou_db_pg::bridge_custom`) so any existing OneUptime database (from `InitialMigration1717605043663` onward) can replay all 1,389 post-initial schema migrations in Rust, followed by any Rust-owned schema migrations (`<13-digit-timestamp>-<Name>.sql`) so rollback checks (`Scripts/Install/RollbackCheck.js` for `npm run rollback`, `rust/crates/ou-ops/src/rollback_check.rs` for `oneuptime rollback`) can read them from git, and so `npm run update` and `oneuptime update` can tell, before anything changes, whether the release they go to has migrations to run and needs a backup first (`Scripts/Install/ReleaseMigrations.js`, `rust/crates/ou-ops/src/release_migrations.rs`). The update that reads this folder is the one of the release before: keep the folder and its file names where they are.
- [`rust/crates/ou-db-ch/baseline`](../../rust/crates/ou-db-ch/baseline): ClickHouse tables and materialized views (`schema.sql`), templated with `__OU_DATABASE__` and `__OU_CLUSTER__`.

Do **not** edit the frozen PostgreSQL baseline files for new schema changes. Instead, every new PostgreSQL schema change is authored as a Rust [`SqlMigration`](../../rust/crates/ou-db-pg/src/schema_migrations.rs), applied after the baseline and recorded in `ou_schema_migrations`.

### Making a PostgreSQL schema change

1. **Update the Schema IR.** Edit the model's JSON file directly in `rust/schema-ir/postgres/<Model>.json` or `rust/schema-ir/clickhouse/<Model>.json` (every model is a readable, line-oriented text file compiled by `ou-schema-ir/build.rs`), then validate and regenerate derived artifacts (`@oneuptime/sdk`, OpenAPI 3.1, MCP tool schemas, Terraform/Crossplane inputs):

   ```bash
   cd rust
   cargo run --bin oneuptime -- generate schema-validate
   cargo run --bin oneuptime -- generate all
   ```

2. **Add a `SqlMigration` entry.** Place the SQL file in `rust/crates/ou-db-pg/migrations/<13-digit-timestamp>-<Name>.sql` (included with `include_str!`) and append a new [`SqlMigration`](../../rust/crates/ou-db-pg/src/schema_migrations.rs) to `rust_schema_migrations()` in [`rust/crates/ou-db-pg/src/release.rs`](../../rust/crates/ou-db-pg/src/release.rs). `oneuptime migrate` applies that list after the baseline, and so does every test database (`ou_db_pg::testing`), so the tests read the column you add:
   - Give it a millisecond `timestamp` strictly greater than the previous migration's timestamp.
   - Give it a unique, descriptive `name` (recorded in `ou_schema_migrations`).
   - Set `non_transactional: true` for statements that must run outside a transaction (`CREATE INDEX CONCURRENTLY`, `DROP INDEX CONCURRENTLY`, `VALIDATE CONSTRAINT`), and make each non-transactional statement idempotent (`IF NOT EXISTS` / `IF EXISTS`) so an interrupted run can safely retry it.
   - Keep every statement compliant with [`ou_db_pg::validate_online_ddl`](../../rust/crates/ou-db-pg/src/lib.rs); `run_schema_migrations` refuses any migration that violates it, and the unit test `rust_schema_migrations_are_ordered_unique_and_online_ddl_safe` checks every registered migration in CI (`every_migration_file_is_applied` checks that every file in `migrations/` is registered or a bridge migration, and that every registered migration has its file there).

3. **Test against a real PostgreSQL.** On each pull request every migration runs on a database with rows in all its tables ([`migrations_over_rows.rs`](../../rust/crates/ou-db-pg/tests/integration/migrations_over_rows.rs)): a row with a value in every column, another like it, and one with only what the table asks for. A migration that one of them stops would stop an operator's update as well. The database that they leave must have the columns of the Schema IR, as it describes them, and no others ([`schema_and_database.rs`](../../rust/crates/ou-db-pg/tests/integration/schema_and_database.rs) lists the few that only the server itself uses). Beside that, run `oneuptime migrate` (and `oneuptime migrate --dry-run`) against a local PostgreSQL instance and verify both a fresh database (frozen baseline + Rust migrations) and an existing database upgrade path.

### When you add a new model

Most table properties are generated straight from `rust/schema-ir/` into `ou_schema_ir::PgTableDescriptor` (including `can_access_if_can_read_on`, `current_user_can_access_column_by`, `has_time_ordered_ids`, `access_control_column`, and `tenant_column`). For the remaining product-level registries, schema-walking unit tests across the workspace fail automatically when a new model is missing:

- **Shared lists (`ou-schema-ir`):** `TELEMETRY_RETENTION_RESOURCE_TABLES` (tables with `retainTelemetryDataForDays`) and `COUNT_BY_GROUP_REFUSED_TABLES` (private-record parts and other count-by-group refusals) in [`shared_lists.rs`](../../rust/crates/ou-schema-ir/src/shared_lists.rs).
- **Database metadata & guards (`ou-db-pg`):** `OwnerTableRegistry::ALL` and `OWNER_ONLY_COLUMNS` ([`metadata/tests.rs`](../../rust/crates/ou-db-pg/src/metadata/tests.rs)), `MATCH_LISTS` / `SCOPE_LISTS` for rule tables with `emptiedLimits` ([`rule_emptied_limits.rs`](../../rust/crates/ou-db-pg/src/rule_emptied_limits.rs)), `LISTS_FROM_REPLICA_TABLES` for `@TimeOrderedIds` tables ([`read_replica.rs`](../../rust/crates/ou-db-pg/src/read_replica.rs)), `OWNED_THROUGH`, `UNIQUE_COLUMN_BY_SPECS`, `PRODUCT_RECORD_TABLES`, and `record_privacy`.
- **Project leave & custom fields (`ou-domain-core`):** `UNCONDITIONAL_OWNER_USER_TABLES`, `LIFECYCLE_OWNER_USER_TABLES`, and `PERSONAL_NOTIFICATION_TABLES` ([`leave_project.rs`](../../rust/crates/ou-domain-core/src/project_defaults/leave_project.rs)), and `CUSTOM_FIELD_DEFINITION_TABLES` ([`files_settings/mod.rs`](../../rust/crates/ou-domain-core/src/files_settings/mod.rs)).
- **Rules & feeds (`ou-domain-platform`, `ou-model-hooks`, `ou-workers`, `ou-workflow`):** `RULE_RUN_SPECS` ([`rule_run_permission.rs`](../../rust/crates/ou-domain-platform/src/rule_run_permission.rs)), `LABEL_AND_OWNER_RULE_TABLES` ([`label_and_owner_rules.rs`](../../rust/crates/ou-model-hooks/src/label_and_owner_rules.rs)), `OWNED_RESOURCES` ([`owner_feeds.rs`](../../rust/crates/ou-model-hooks/src/owner_feeds.rs)), `RESOURCE_FEEDS` ([`resource_feeds.rs`](../../rust/crates/ou-model-hooks/src/resource_feeds.rs)), `OWNER_ADDED_SPECS` ([`owner_added.rs`](../../rust/crates/ou-workers/src/executors/owner_added.rs)), and `READ_THROUGH` / `ALSO_PART_OF` ([`private_records.rs`](../../rust/crates/ou-workflow/src/private_records.rs)).

### How `oneuptime migrate` runs

`oneuptime migrate` brings PostgreSQL and ClickHouse to this release's schema and initializes the installation:

1. **Major-version guard.** Refuses an upgrade that skips a major version when `GlobalConfig.lastMigratedVersion` is recorded (`>= 18.5.0`; `--allow-major-skip` or `ONEUPTIME_ALLOW_MAJOR_SKIP=true` overrides). Older databases created before `lastMigratedVersion` existed pass through the guard.
2. **PostgreSQL schema (`ou-db-pg`).** Under the PostgreSQL schema migration advisory lock:
   - On an empty database, applies the frozen baseline in resumable chunks (`ou_baseline_progress`) and seeds `GlobalConfig`.
   - On an existing OneUptime database (any release with `InitialMigration1717605043663` applied), replays every missing historical TypeORM migration from `typeorm_bridge.json.gz` (plus dynamic handlers in `ou_db_pg::bridge_custom`) and the two post-18.7.0 bridge migrations (`rust/crates/ou-db-pg/migrations/`) idempotently and records each in `public.migrations` (taking an Enterprise pre-upgrade backup first when configured).
   - On an existing database at or ahead of the frozen baseline, verifies the baseline's migrations are present (ignoring newer migrations, deferred background worker markers containing `:`, and all 254 data migrations that this release runs itself when absent).
   - If Enterprise pre-upgrade backups are enabled and Rust `SqlMigration`s are pending, requests and waits for a pre-upgrade backup (`ou_setup::pre_upgrade_backup`) before applying them.
   - Applies pending Rust `SqlMigration`s in timestamp order and records each in `ou_schema_migrations`.
   - Ensures Rust-owned `ou_*` job and lease tables (`ou_jobs`, `ou_job_dead_letters`, `ou_job_list_items`, `ou_cron_leases`, `ou_schema_migrations`) exist.
3. **Encryption key check (`ou_setup::key_check`).** Verifies `ENCRYPTION_SECRET` (and `ENCRYPTION_SECRET_PREVIOUS`) against `InstanceEncryptionKeyCheck`. Runtime pods with `RUN_DATABASE_MIGRATIONS_ON_BOOT=false` wait up to `DATABASE_MIGRATION_WAIT_TIMEOUT_MS` for PostgreSQL to reach this release's schema and run the same `ENCRYPTION_SECRET` check at boot before answering ready.
4. **ClickHouse schema sync (`ou-db-ch`).** Applies missing ClickHouse tables, columns, and materialized views (`ON CLUSTER` when `CLICKHOUSE_CLUSTER_NAME` is configured), renames pre-cluster standalone tables to `<Table>_preclustered` before creating `Distributed` tables in cluster mode, recreates stale `TO`-backed materialized views when their definition changed, and records `ClickhouseSchemaSync`.
5. **Data and startup migrations (`ou_setup` / `ou_app`).** Runs all 254 built-in data migrations in exact `18.7.6` execution order whenever an upgrading database has not yet recorded them — all 199 pre-`17.0.0` (and baseline-covered) data migrations (`ou_setup::migrations_pre17` + 30 domain-engine-backed migrations via `ou_app::data_migration_domain`), `UpdateGlobalConfigFromEnv`, all 29 `17.x` data migrations (`ou_setup::migrations_17x` + 9 domain-engine-backed migrations), and all 25 `18.x` PostgreSQL and ClickHouse data migrations (`ou_setup::migrations_18x`) — so any installation from `InitialMigration1717605043663` (including `12.x`) can upgrade directly to the Rust release, followed by startup migrations (global LLM provider, bundled global Runner, help/support, first admin), recording the run in `MigrationRun`, `InstanceChangeEvent`, and `MigrationFailure` for OneUptime Health. A process that runs the workers with `RUN_DATABASE_MIGRATIONS_ON_BOOT=false` also starts the startup migrations in the background at every start, as the Node release did, once the schema is ready and `ENCRYPTION_SECRET` is checked: under the same advisory lock, so replicas run them one at a time. While the server has no account, they write the link that creates the first admin to the log.

### The release before keeps working

The release before a migration runs on the schema the migration leaves. During a Helm rollout its pods keep serving until the new ones replace them, and after a rollback (`helm rollback`) it runs there until a backup is restored. Queries and inserts name the columns the earlier release expects, so dropping or renaming a column it still reads breaks writes (`column ... does not exist`) until the column is restored. Follow expand-then-contract:

- **A release that stops using a column keeps it**, nullable or with a default. Make a `NOT NULL` column without a default nullable first so new inserts can omit it, and wait for a later major version to drop it.
- **A later major version drops it.** Any release of the prior major version may upgrade straight to the next major version and run on its schema during rollout. Only contract columns/tables that have been unused since the first release of the previous major version (or earlier), and mark contract drops clearly with `-- contract: unused since <release>`.
- **A renamed column is a new one.** Add the new column, backfill/dual-write in the expanding release, and drop the old column in a later major version.
- **A changed type is a new column too**, unless the previous release reads and writes the new type identically (for example, widening `character varying` or changing it to `text`).
- **A table** stays when its model is removed and is dropped in a later major version ([Dropping a table](#dropping-a-table)).

Each pull request holds every migration to this (`no_migration_takes_away_what_the_release_before_uses` in [`rollback_check.rs`](../../rust/crates/ou-ops/tests/ops/rollback_check.rs)). One that drops, renames or retypes a column or a table that it did not make itself is refused, unless its marker names the first release of the previous major version or an earlier one. `oneuptime rollback` reads migrations with the same code. That code does not know a wider text as harmless yet: the first migration that widens a column teaches it.

Each release is verified end-to-end by `test-previous-release-on-new-schema` ([`release.yml`](../../.github/workflows/release.yml)), which runs the previous release's smoke suite against a database migrated by the new release, and by `test-update-from-previous-release`, which updates the previous release with `npm run upgrade` and then looks for every record people had ([RELEASING.md](../../RELEASING.md#when-the-release-run-fails)).

### Indexes and foreign keys on existing tables

A migration holds every lock it takes until it commits, and plain DDL on a populated table blocks writers for the entire scan:

- `CREATE INDEX ...` holds `SHARE` on the table for the whole build.
- `ALTER TABLE ... ADD CONSTRAINT ... FOREIGN KEY ...` holds `SHARE ROW EXCLUSIVE` on both tables while scanning every row.
- `DROP INDEX ...` holds `ACCESS EXCLUSIVE` on the table.

Always use online DDL on existing tables in a `non_transactional: true` `SqlMigration`:

- Build indexes with `CREATE [UNIQUE] INDEX CONCURRENTLY IF NOT EXISTS ...`.
- Drop indexes with `DROP INDEX CONCURRENTLY IF EXISTS ...`.
- Add foreign keys with `ALTER TABLE ... ADD CONSTRAINT ... FOREIGN KEY (...) REFERENCES ... NOT VALID;`, followed by `ALTER TABLE ... VALIDATE CONSTRAINT ...;` (which takes `SHARE UPDATE EXCLUSIVE` and does not block reads or writes).
- Tables newly created in the same migration are empty: write their constraints into `CREATE TABLE`. Build any further index of theirs `CONCURRENTLY` too, as the check below does not know a new table from an old one. When the migration also changes a table that is in use, give those indexes a migration of their own, so that the rest runs in a transaction and keeps to `DATABASE_MIGRATION_LOCK_TIMEOUT_MS`.

[`ou_db_pg::validate_online_ddl`](../../rust/crates/ou-db-pg/src/lib.rs) enforces these rules automatically before any migration runs.

### Rewrites and scans of existing tables

Some `ALTER TABLE` forms take `ACCESS EXCLUSIVE` and rewrite or scan every row before releasing the lock:

- **`ALTER COLUMN "c" TYPE ...`** rewrites the table unless it is binary-compatible (widening `character varying` or converting `character varying` to `text`). For incompatible types, add a new column, backfill in batches, switch reads/writes, and contract in a later major version.
- **`ALTER COLUMN "c" SET NOT NULL`** scans every row unless PostgreSQL can prove no `NULL`s exist via a validated `CHECK` constraint:
  1. Add `CHECK ("c" IS NOT NULL) NOT VALID`.
  2. In a `non_transactional: true` migration, run `VALIDATE CONSTRAINT`.
  3. Then run `SET NOT NULL` without a full table scan.
- **`ADD CONSTRAINT ... CHECK (...)`** scans every row; add it `NOT VALID` and validate separately.
- **`ADD CONSTRAINT ... UNIQUE`** (or `PRIMARY KEY`) builds an index under lock; build the unique index `CONCURRENTLY` first and attach it with `ADD CONSTRAINT ... UNIQUE USING INDEX "..."`.
- **Volatile column defaults** (`gen_random_uuid()`, `clock_timestamp()`, `random()`, `serial`, stored generated columns) rewrite every row; use a constant or `now()`, or backfill in batches.

### Dropping a table

Leave removed tables intact until a later major version so the previous release keeps running during rollouts and rollbacks. Because `DROP TABLE` takes `ACCESS EXCLUSIVE` on tables referenced by its foreign keys (including `"User"` and `"Project"`), put contract table drops in a dedicated migration of their own (`DROP TABLE IF EXISTS "A", "B"`) so lock duration is minimal.

### Storage parameters

`ALTER TABLE ... SET (fillfactor = ..., autovacuum_... = ...)` takes `SHARE UPDATE EXCLUSIVE`, rewrites nothing, and is safe in an ordinary transactional migration. Keep `fillfactor` below 100 only where updates avoid indexed columns (HOT updates), and avoid indexing frequently rewritten timestamp columns directly.

### Migrations that change permission rows

A migration that modifies rows in `TeamMember`, `TeamPermission`, `ApiKeyPermission`, `CustomRolePermission`, or their label join tables writes PostgreSQL directly without rebuilding cached member permission sets in Valkey. Bump the permission-cache invalidation generation in `ou-auth` whenever a migration alters existing permission rows so cached sets rebuild on next read.

## ClickHouse schema and data migrations

ClickHouse schema definitions live in [`rust/crates/ou-db-ch`](../../rust/crates/ou-db-ch) (frozen baseline in `baseline/schema.sql`, cluster-aware sync in `src/schema.rs`).

- **A new column** stands in the Schema IR and twice in `baseline/schema.sql`: in its table `Name`, and in `NameLocal`, which keeps the rows. A test compares the three ([`schema_live.rs`](../../rust/crates/ou-db-ch/tests/integration/schema_live.rs)), and the schema sync adds the column to a database that is there already.
- **Cluster awareness.** Single-node and clustered installs both substitute `CLICKHOUSE_DATABASE` and `CLICKHOUSE_CLUSTER_NAME` (`ON CLUSTER`). Any new ClickHouse DDL must work with and without `CLICKHOUSE_CLUSTER_NAME`.
- **Idempotency.** Use `IF NOT EXISTS` / `IF EXISTS` and verify current schema before mutating so retries after partial failure succeed cleanly.
- **Avoid blocking upgrades.** Schedule heavy ClickHouse mutations asynchronously rather than waiting for synchronous rewrites during `oneuptime migrate`.
- **Data migrations.** Rust data migrations and startup initializers live in [`rust/crates/ou-setup`](../../rust/crates/ou-setup) and run under PostgreSQL advisory locks, recorded in `DataMigrations` and `MigrationRun`.
