//! PostgreSQL pool, baseline DDL snapshot, advisory-locked schema & data
//! migration runners, static `OnlineDdl` guard, parameterized query compiler,
//! multi-tenant RBAC engine, and generic `PgService` (`ou-db-pg`).

pub mod metadata;
pub mod props;
pub mod query;
pub mod rbac;
pub mod service;

pub use metadata::{
    find_column, find_link_table_relation, find_relation, find_table, has_markdown_columns,
    is_count_by_group_column, is_excluded_for_read, is_owner_only_column, is_retired_column,
    is_scope_exempt_permission, is_server_owned_on_create, is_server_owned_on_update,
    join_table_columns, list_order_spec, list_relation_columns, operational_wildcard_for,
    parent_access_rule, table_name_to_join_fk, target_table_of, BillingPlanGate,
    BillingPlanGateRegistry, LinkTableRelation, ListOrderSpec, OwnerTableEntry, OwnerTableRegistry,
    ParentAccessRule, COUNT_BY_GROUP_COLUMN_TYPES, EXCLUDED_COLUMNS_FOR_READ, LINK_TABLE_RELATIONS,
    LIST_ORDER_SPECS, NUMBERED_LIST_TABLES, OPERATIONAL_RESOURCE_WILDCARDS, OWNER_ONLY_COLUMNS,
    RETIRED_COLUMNS, SCOPE_EXEMPT_PERMISSIONS, SYSTEM_SERVER_OWNED_COLUMNS,
};
pub use props::{
    DatabaseRequestType, DbError, InteractionProps, PermissionScope, PlanType,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
pub use query::{
    compile_branches_where, compile_capped_count, compile_count_by_group, compile_delete,
    compile_insert, compile_m2m_batch_read, compile_paged_find, compile_sort, compile_update,
    escape_like_literal, extract_uuid, glob_to_like_pattern, holds_for_empty_column, quote_ident,
    sanitize_retired_query, sanitize_retired_select, sanitize_retired_sort, sanitize_select,
    single_pk_lookup_id, unwrap_typed_wire_scalar, validate_uuid, CompiledSql, FindStrategy,
    PagedFindPlan, ParamBinder, RetiredQuerySanitization, ScopePredicate, ScopedQueryBranch,
    SelectPlan, SelectedRelation, SortDirection, SortItem, SqlParam, WhereOptions,
    COUNT_BY_GROUP_MAX_COLUMNS, COUNT_BY_GROUP_MAX_GROUPS, EXAMPLE_UUID, MAX_JSON_QUERY_KEYS,
    MAX_JSON_QUERY_KEY_LENGTH, MAX_JSON_QUERY_VALUES_PER_KEY, MAX_SELECT_DEPTH,
    MAX_WILDCARD_PATTERNS, MONOTONIC_UPDATED_AT_SQL, NUMERIC_TEXT_SQL_REGEX,
};
pub use rbac::{
    ColumnWithholdingPlan, HeldPermissions, RbacCreateResult, RbacEngine, RbacQueryResult,
    RbacUpdateResult, MIN_ROTATED_SCIM_BEARER_TOKEN_LENGTH,
};
pub use service::{
    can_emit_workflow_for_record, compute_move_in_list, parse_list_changes, AuditEmitter,
    AuditEvent, CountByGroupExecRequest, CountByGroupResult, CountByGroupRow, CountExecRequest,
    CountResult, CreateResult, DeleteExecRequest, FindExecRequest, FindResult, InMemoryPgExecutor,
    InsertExecRequest, ListChange, ListChanges, M2mWrite, MoveInListExecRequest, MoveInListResult,
    MovedRow, NoopPgHooks, PgDriverErrorInfo, PgExecutor, PgHooks, PgRow, PgService,
    PgServiceConfig, PostgresErrorTranslator, PubSubRealtimeEmitter, ReadReplicaDecision,
    ReadReplicaRouter, RealtimeEvent, RealtimeEventEmitter, RecordOwnershipInfo,
    RecordingAuditEmitter, RecordingWorkflowEmitter, Slug, SqlxPgExecutor, UpdateExecRequest,
    WorkflowTriggerEmitter, WorkflowTriggerEvent, LISTS_FROM_REPLICA_TABLES, SLUG_SUFFIX_LENGTH,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row};
use std::str::FromStr;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

/// Exact Postgres session advisory lock ID matching `SchemaMigrationRunnerLock.ts`.
pub const SCHEMA_MIGRATION_ADVISORY_LOCK_ID: i64 = 8_029_466_109_966_647_299;
/// Exact Postgres session advisory lock ID matching `DataMigration.ts`.
pub const DATA_MIGRATION_ADVISORY_LOCK_ID: i64 = 8_029_466_109_966_647_297;
/// Baseline migration name recorded when initialized from scratch.
pub const BASELINE_MIGRATION_NAME: &str = "0000_baseline";
/// Embedded baseline DDL snapshot SQL.
pub const BASELINE_SQL: &str = include_str!("../migrations/0000_baseline.sql");

/// PostgreSQL infrastructure and migration errors.
#[derive(Debug, Error)]
pub enum PgError {
    /// Connection or query execution failed.
    #[error("postgres error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// A SQL migration violated `OnlineDdl` safety rules.
    #[error("OnlineDdl violation in migration '{migration}': {violations:?}")]
    OnlineDdlViolation {
        /// Migration name.
        migration: String,
        /// All detected blocking/unsafe DDL statements.
        violations: Vec<String>,
    },
    /// A data migration returned an application error.
    #[error("data migration '{name}' failed: {reason}")]
    DataMigrationFailed {
        /// Data migration name.
        name: String,
        /// Failure reason.
        reason: String,
    },
}

/// Pool sizing and timeout configuration for PostgreSQL.
#[derive(Debug, Clone)]
pub struct PgPoolConfig {
    /// Connection URI (`postgres://user:pass@host:5432/db`).
    pub url: String,
    /// Maximum pool connections (default `20`).
    pub max_connections: u32,
    /// Acquire timeout (default `10s`).
    pub acquire_timeout: Duration,
    /// Per-statement lock timeout in milliseconds (default `3000`, `2000` for migrations).
    pub lock_timeout_ms: u64,
}

impl PgPoolConfig {
    /// Creates a `PgPoolConfig` with OneUptime defaults.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            max_connections: 20,
            acquire_timeout: Duration::from_secs(10),
            lock_timeout_ms: 3_000,
        }
    }
}

/// Connects a `sqlx::PgPool` configured with `lock_timeout`.
pub async fn connect_pool(config: &PgPoolConfig) -> Result<PgPool, PgError> {
    let opts = PgConnectOptions::from_str(&config.url)?;
    let lock_ms = config.lock_timeout_ms;
    let pool = PgPoolOptions::new()
        .max_connections(config.max_connections)
        .acquire_timeout(config.acquire_timeout)
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                let sql = format!("SET lock_timeout = '{lock_ms}ms'");
                sqlx::query(&sql).execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(opts)
        .await?;
    Ok(pool)
}

/// Validates a SQL migration script against OneUptime's `OnlineDdl` rules
/// (`SchemaMigrationsOnlineDdl.test.ts`):
/// - `CREATE [UNIQUE] INDEX` must use `CONCURRENTLY`
/// - `DROP INDEX` must use `CONCURRENTLY`
/// - `ADD CONSTRAINT ... FOREIGN KEY` must use `NOT VALID`
/// - `ADD CONSTRAINT ... CHECK` must use `NOT VALID`
/// - `ALTER COLUMN ... SET NOT NULL` is disallowed on existing tables
/// - `ADD [COLUMN] ... DEFAULT gen_random_uuid()/random()` volatile defaults are disallowed
pub fn validate_online_ddl(sql: &str) -> Vec<String> {
    let mut violations = Vec::new();
    for raw_stmt in sql.split(';') {
        let cleaned = strip_sql_comments(raw_stmt);
        let upper = normalize_whitespace_upper(&cleaned);
        if upper.is_empty() {
            continue;
        }
        if (upper.starts_with("CREATE INDEX ") || upper.starts_with("CREATE UNIQUE INDEX "))
            && !upper.contains(" CONCURRENTLY ")
        {
            violations.push(format!(
                "blocking CREATE INDEX without CONCURRENTLY: {}",
                truncate_stmt(&upper)
            ));
        }
        if upper.starts_with("DROP INDEX ") && !upper.contains(" CONCURRENTLY ") {
            violations.push(format!(
                "blocking DROP INDEX without CONCURRENTLY: {}",
                truncate_stmt(&upper)
            ));
        }
        if upper.contains("ALTER TABLE ")
            && upper.contains(" ADD CONSTRAINT ")
            && upper.contains(" FOREIGN KEY ")
            && !upper.contains(" NOT VALID")
        {
            violations.push(format!(
                "blocking FOREIGN KEY constraint without NOT VALID: {}",
                truncate_stmt(&upper)
            ));
        }
        if upper.contains("ALTER TABLE ")
            && upper.contains(" ADD CONSTRAINT ")
            && upper.contains(" CHECK ")
            && !upper.contains(" NOT VALID")
        {
            violations.push(format!(
                "blocking CHECK constraint without NOT VALID: {}",
                truncate_stmt(&upper)
            ));
        }
        if upper.contains("ALTER TABLE ") && upper.contains(" SET NOT NULL") {
            violations.push(format!(
                "table-scanning SET NOT NULL (use CHECK ... NOT VALID first): {}",
                truncate_stmt(&upper)
            ));
        }
        if upper.contains("ALTER TABLE ")
            && upper.contains(" ADD ")
            && upper.contains(" DEFAULT ")
            && (upper.contains("GEN_RANDOM_UUID()")
                || upper.contains("UUID_GENERATE_V4()")
                || upper.contains("CLOCK_TIMESTAMP()")
                || upper.contains("RANDOM()"))
        {
            violations.push(format!(
                "table-rewriting volatile column DEFAULT: {}",
                truncate_stmt(&upper)
            ));
        }
    }
    violations
}

fn strip_sql_comments(stmt: &str) -> String {
    let mut out = String::with_capacity(stmt.len());
    for line in stmt.lines() {
        let code = line.split("--").next().unwrap_or("");
        out.push_str(code);
        out.push(' ');
    }
    out
}

fn normalize_whitespace_upper(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for up in ch.to_uppercase() {
                out.push(up);
            }
            prev_space = false;
        }
    }
    out.trim().to_string()
}

fn truncate_stmt(s: &str) -> &str {
    let limit = 96.min(s.len());
    let mut end = limit;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// A versioned post-baseline SQL schema migration.
#[derive(Debug, Clone)]
pub struct SqlMigration {
    /// Monotonic millisecond timestamp matching TypeORM's `migrations.timestamp`.
    pub timestamp: i64,
    /// Unique migration name matching `migrations.name`.
    pub name: String,
    /// SQL statements to execute.
    pub sql: String,
    /// Whether statements must run outside an explicit transaction (required for `CONCURRENTLY`).
    pub non_transactional: bool,
}

/// Summary report returned by `run_schema_migrations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaMigrationReport {
    /// `true` if `0000_baseline.sql` was executed on an empty database.
    pub baseline_applied: bool,
    /// `true` if `0000_baseline.sql` was skipped because historical Node migrations already existed.
    pub baseline_skipped_existing_db: bool,
    /// Names of post-baseline migrations applied during this run.
    pub applied: Vec<String>,
}

/// Runs baseline + pending SQL migrations under Postgres advisory lock
/// `SCHEMA_MIGRATION_ADVISORY_LOCK_ID` (`8029466109966647299`), enforcing `OnlineDdl`
/// on every post-baseline migration.
pub async fn run_schema_migrations(
    pool: &PgPool,
    migrations: &[SqlMigration],
) -> Result<SchemaMigrationReport, PgError> {
    // Validate OnlineDdl rules upfront before touching the database.
    for mig in migrations {
        let violations = validate_online_ddl(&mig.sql);
        if !violations.is_empty() {
            return Err(PgError::OnlineDdlViolation {
                migration: mig.name.clone(),
                violations,
            });
        }
    }

    let mut lock_conn = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(SCHEMA_MIGRATION_ADVISORY_LOCK_ID)
        .execute(&mut *lock_conn)
        .await?;

    let result = run_schema_migrations_locked(pool, migrations).await;

    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(SCHEMA_MIGRATION_ADVISORY_LOCK_ID)
        .execute(&mut *lock_conn)
        .await;

    result
}

async fn run_schema_migrations_locked(
    pool: &PgPool,
    migrations: &[SqlMigration],
) -> Result<SchemaMigrationReport, PgError> {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "migrations" (
            "id" SERIAL PRIMARY KEY NOT NULL,
            "timestamp" BIGINT NOT NULL,
            "name" VARCHAR NOT NULL
        )"#,
    )
    .execute(pool)
    .await?;

    let existing_rows = sqlx::query(r#"SELECT "name" FROM "migrations""#)
        .fetch_all(pool)
        .await?;
    let existing_names: Vec<String> = existing_rows
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect();

    let mut baseline_applied = false;
    let mut baseline_skipped_existing_db = false;

    if existing_names.is_empty() {
        execute_sql_batch(pool, BASELINE_SQL).await?;
        sqlx::query(r#"INSERT INTO "migrations" ("timestamp", "name") VALUES ($1, $2)"#)
            .bind(0_i64)
            .bind(BASELINE_MIGRATION_NAME)
            .execute(pool)
            .await?;
        baseline_applied = true;
    } else if !existing_names.iter().any(|n| n == BASELINE_MIGRATION_NAME) {
        // Existing Node-era database with TypeORM migrations: skip baseline DDL cleanly.
        baseline_skipped_existing_db = true;
    }

    let mut applied = Vec::new();
    for mig in migrations {
        if existing_names.iter().any(|n| n == &mig.name) {
            continue;
        }
        if mig.non_transactional {
            execute_sql_batch(pool, &mig.sql).await?;
            sqlx::query(r#"INSERT INTO "migrations" ("timestamp", "name") VALUES ($1, $2)"#)
                .bind(mig.timestamp)
                .bind(&mig.name)
                .execute(pool)
                .await?;
        } else {
            let mut tx = pool.begin().await?;
            for stmt in split_executable_statements(&mig.sql) {
                sqlx::query(&stmt).execute(&mut *tx).await?;
            }
            sqlx::query(r#"INSERT INTO "migrations" ("timestamp", "name") VALUES ($1, $2)"#)
                .bind(mig.timestamp)
                .bind(&mig.name)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        applied.push(mig.name.clone());
    }

    Ok(SchemaMigrationReport {
        baseline_applied,
        baseline_skipped_existing_db,
        applied,
    })
}

async fn execute_sql_batch(pool: &PgPool, sql: &str) -> Result<(), PgError> {
    for stmt in split_executable_statements(sql) {
        sqlx::query(&stmt).execute(pool).await?;
    }
    Ok(())
}

fn split_executable_statements(sql: &str) -> Vec<String> {
    sql.split(';')
        .map(|s| strip_sql_comments(s).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Idempotent Postgres data migration hook (`#13764`, matching `DataMigrationBase`).
#[async_trait]
pub trait PgDataMigration: Send + Sync {
    /// Unique stable name recorded in `"DataMigrations"`.
    fn name(&self) -> &str;
    /// Executes the idempotent migration against `pool`.
    async fn migrate(&self, pool: &PgPool) -> Result<(), String>;
}

/// Runs unexecuted `PgDataMigration` hooks sequentially under advisory lock
/// `DATA_MIGRATION_ADVISORY_LOCK_ID` (`8029466109966647297`).
pub async fn run_data_migrations(
    pool: &PgPool,
    migrations: &[&dyn PgDataMigration],
) -> Result<Vec<String>, PgError> {
    let mut lock_conn = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(DATA_MIGRATION_ADVISORY_LOCK_ID)
        .execute(&mut *lock_conn)
        .await?;

    let result = run_data_migrations_locked(pool, migrations).await;

    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(DATA_MIGRATION_ADVISORY_LOCK_ID)
        .execute(&mut *lock_conn)
        .await;

    result
}

async fn run_data_migrations_locked(
    pool: &PgPool,
    migrations: &[&dyn PgDataMigration],
) -> Result<Vec<String>, PgError> {
    let mut executed = Vec::new();
    for mig in migrations {
        let already = sqlx::query(
            r#"SELECT "executed" FROM "DataMigrations" WHERE "name" = $1 AND "executed" = TRUE LIMIT 1"#,
        )
        .bind(mig.name())
        .fetch_optional(pool)
        .await?;

        if already.is_some() {
            continue;
        }
        if let Err(reason) = mig.migrate(pool).await {
            return Err(PgError::DataMigrationFailed {
                name: mig.name().to_string(),
                reason,
            });
        }
        sqlx::query(
            r#"INSERT INTO "DataMigrations" ("_id", "name", "executed", "executedAt")
               VALUES ($1, $2, TRUE, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(mig.name())
        .execute(pool)
        .await?;
        executed.push(mig.name().to_string());
    }
    Ok(executed)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestSeedMigration;

    #[async_trait]
    impl PgDataMigration for TestSeedMigration {
        fn name(&self) -> &str {
            "SeedDefaultRustTestProject"
        }

        async fn migrate(&self, pool: &PgPool) -> Result<(), String> {
            let res = sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug")
                   VALUES ($1, 'Demo', 'demo-rust-test')
                   ON CONFLICT ("slug") DO NOTHING"#,
            )
            .bind(Uuid::new_v4())
            .execute(pool)
            .await;
            assert!(res.is_ok());
            Ok(())
        }
    }

    struct FailingDataMigration;

    #[async_trait]
    impl PgDataMigration for FailingDataMigration {
        fn name(&self) -> &str {
            "AlwaysFails"
        }

        async fn migrate(&self, _pool: &PgPool) -> Result<(), String> {
            Err("simulated data migration failure".to_string())
        }
    }

    #[test]
    fn online_ddl_guard_catches_blocking_ddl_and_allows_safe_online_ddl() {
        let safe_sql = r#"
            -- Safe online DDL statements
            CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_jobs_queue ON "ou_jobs" ("queue");
            DROP INDEX CONCURRENTLY IF EXISTS idx_old;
            ALTER TABLE "Project" ADD CONSTRAINT fk_test FOREIGN KEY ("_id") REFERENCES "User"("_id") NOT VALID;
            ALTER TABLE "Project" ADD CONSTRAINT chk_name CHECK ("name" <> '') NOT VALID;
            ALTER TABLE "Project" ADD COLUMN "tag" VARCHAR(50) DEFAULT 'default';
        "#;
        assert!(validate_online_ddl(safe_sql).is_empty());

        let unsafe_sql = r#"
            CREATE INDEX idx_bad ON "Project" ("name");
            CREATE UNIQUE INDEX idx_bad_u ON "Project" ("slug");
            DROP INDEX idx_old_bad;
            ALTER TABLE "Project" ADD CONSTRAINT fk_bad FOREIGN KEY ("_id") REFERENCES "User"("_id");
            ALTER TABLE "Project" ADD CONSTRAINT chk_bad CHECK ("name" <> '');
            ALTER TABLE "Project" ALTER COLUMN "name" SET NOT NULL;
            ALTER TABLE "Project" ADD COLUMN "token" UUID DEFAULT gen_random_uuid();
        "#;
        let violations = validate_online_ddl(unsafe_sql);
        assert_eq!(violations.len(), 7);
        assert!(!split_executable_statements(BASELINE_SQL).is_empty());
        assert_eq!(truncate_stmt("short"), "short");
        assert_eq!(truncate_stmt(&"a".repeat(200)).len(), 96);
        assert!(truncate_stmt(&format!("{}é", "a".repeat(95))).len() <= 96);
    }

    #[tokio::test]
    async fn pool_config_invalid_url_and_upfront_online_ddl_rejection(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = PgPoolConfig::new("not-a-valid-postgres-url");
        assert_eq!(cfg.max_connections, 20);
        assert_eq!(cfg.lock_timeout_ms, 3_000);
        assert!(connect_pool(&cfg).await.is_err());

        // Exercise connect_pool pool builder path against closed localhost port (instant ECONNREFUSED)
        let mut unreachable_cfg = PgPoolConfig::new("postgres://u:p@127.0.0.1:1/db");
        unreachable_cfg.acquire_timeout = Duration::from_millis(50);
        assert!(connect_pool(&unreachable_cfg).await.is_err());

        let lazy = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://u:p@127.0.0.1:1/db")?;
        let bad = SqlMigration {
            timestamp: 1,
            name: "BlockingMigration".into(),
            sql: "CREATE INDEX idx_block ON \"Project\" (\"name\");".into(),
            non_transactional: false,
        };
        assert!(matches!(
            run_schema_migrations(&lazy, &[bad]).await,
            Err(PgError::OnlineDdlViolation { .. })
        ));
        assert!(run_schema_migrations(&lazy, &[]).await.is_err());
        assert!(run_data_migrations(&lazy, &[&FailingDataMigration])
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn postgres_baseline_skip_and_migrations_against_live_db(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Ok(base_url) = std::env::var("OU_TEST_PG_URL") {
            let admin_pool = connect_pool(&PgPoolConfig::new(base_url.clone())).await?;
            let db_name = format!("ou_pg_mig_{}", Uuid::new_v4().simple());
            sqlx::query(&format!(r#"CREATE DATABASE "{db_name}""#))
                .execute(&admin_pool)
                .await?;
            let test_url = match base_url.rsplit_once('/') {
                Some((prefix, _)) => format!("{prefix}/{db_name}"),
                None => base_url.clone(),
            };
            let cfg = PgPoolConfig::new(test_url);
            let pool = connect_pool(&cfg).await?;

            // 1. Empty database: applies baseline + subsequent OnlineDdl migration
            let post_mig = SqlMigration {
                timestamp: 1_900_000_000_001,
                name: "AddOuJobsLookupIndex1900000000001".to_string(),
                sql: r#"CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_ou_jobs_queue_avail ON "ou_jobs" ("queue", "available_at");"#.to_string(),
                non_transactional: true,
            };
            let tx_mig = SqlMigration {
                timestamp: 1_900_000_000_002,
                name: "AddProjectTagColumn1900000000002".to_string(),
                sql: r#"ALTER TABLE "Project" ADD COLUMN IF NOT EXISTS "rustMigrationMarker" VARCHAR(32) DEFAULT 'ok';"#.to_string(),
                non_transactional: false,
            };
            let rep1 = run_schema_migrations(&pool, &[post_mig.clone(), tx_mig.clone()]).await?;
            assert!(rep1.baseline_applied);
            assert!(!rep1.baseline_skipped_existing_db);
            assert_eq!(rep1.applied.len(), 2);

            // Re-running is idempotent
            let rep2 = run_schema_migrations(&pool, &[post_mig, tx_mig]).await?;
            assert!(!rep2.baseline_applied);
            assert!(rep2.applied.is_empty());

            // Unsafe OnlineDdl migration is rejected before touching DB
            let bad = SqlMigration {
                timestamp: 1_900_000_000_003,
                name: "BadBlockingIndex".to_string(),
                sql: r#"CREATE INDEX idx_blocking ON "Project" ("name");"#.to_string(),
                non_transactional: false,
            };
            assert!(matches!(
                run_schema_migrations(&pool, &[bad]).await,
                Err(PgError::OnlineDdlViolation { .. })
            ));

            // Data migrations run once, then skip on re-run; failures return DataMigrationFailed
            let seed = TestSeedMigration;
            let ran1 = run_data_migrations(&pool, &[&seed]).await?;
            assert_eq!(ran1, vec!["SeedDefaultRustTestProject"]);
            let ran2 = run_data_migrations(&pool, &[&seed]).await?;
            assert!(ran2.is_empty());

            let failing = FailingDataMigration;
            assert!(matches!(
                run_data_migrations(&pool, &[&failing]).await,
                Err(PgError::DataMigrationFailed { .. })
            ));

            // 2. Simulate pre-existing Node-era database (historical TypeORM row in migrations, no 0000_baseline)
            sqlx::query(r#"DELETE FROM "migrations""#)
                .execute(&pool)
                .await?;
            sqlx::query(r#"INSERT INTO "migrations" ("timestamp", "name") VALUES (1700000000000, 'LegacyNodeMigration1700000000000')"#)
                .execute(&pool)
                .await?;
            let upgrade_rep = run_schema_migrations(&pool, &[]).await?;
            assert!(!upgrade_rep.baseline_applied);
            assert!(upgrade_rep.baseline_skipped_existing_db);

            pool.close().await;
            let _ = sqlx::query(&format!(r#"DROP DATABASE IF EXISTS "{db_name}""#))
                .execute(&admin_pool)
                .await;
            admin_pool.close().await;
        }
        Ok(())
    }
}
