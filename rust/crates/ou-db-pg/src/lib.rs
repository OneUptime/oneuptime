//! PostgreSQL pool, the Node release's schema baseline, advisory-locked
//! schema & data migration runners, static `OnlineDdl` guard, parameterized
//! query compiler, multi-tenant RBAC engine, and generic `PgService`
//! (`ou-db-pg`).

pub mod access_changes;
pub mod ai_run_privacy;
pub mod ai_tool_services;
pub mod archivable_values;
mod archived_picks;
pub mod baseline;
pub mod bridge_18x;
pub(crate) mod bridge_custom;
pub mod column_lineage;
pub mod copied_values;
pub mod create_scope;
pub mod creator_owner;
mod criteria_switch;
pub mod custom_field_files;
pub mod data_check_health;
pub mod data_pipeline_runs;
pub mod data_store_kinds;
pub mod deleted_resource_limits;
pub mod disk_full_writes;
mod empty_values;
pub mod encrypted_json;
pub mod enterprise_features;
mod file_references;
pub mod grant_ceiling;
pub mod heap_future;
pub mod hooks;
mod id_values;
pub mod instance_change_events;
pub mod inventory_items;
pub mod job_with_record;
mod kept_columns;
pub mod kept_values;
pub mod key_from_name;
pub mod labelled_references;
pub mod last_checks;
pub mod last_collected;
pub mod left_undone;
pub mod list_order;
mod longest_texts;
pub mod metadata;
pub mod metrics;
pub mod migration_lock;
pub mod migration_lock_wait;
pub mod migration_progress;
pub mod migration_status;
pub mod milestones;
pub mod monitor_metric_retention;
pub mod named_records;
pub mod natural_order;
pub mod node_takeover;
pub mod on_call_run_feed;
pub mod owed_notices;
pub mod owned_scope;
pub mod page_addresses;
mod parent_write;
mod parts_of_parents;
pub mod password_file;
pub mod pending_invitee_profiles;
pub mod permission_refresh;
pub mod pooler;
pub mod private_user_invitations;
pub mod product_usage;
pub mod project_people;
pub mod project_reference_json;
mod project_reference_tables;
pub mod project_references;
pub mod props;
pub mod query;
pub mod query_timeout;
pub mod rbac;
pub mod read_audience;
pub mod read_audience_reader;
pub mod read_narrowing;
pub mod read_replica;
pub mod reads_with_delete;
mod record_actor;
mod record_memory;
pub mod record_privacy;
pub mod record_rows;
pub mod rehash_on_use;
mod related_columns;
pub mod relation_id;
pub mod release;
pub mod rows_kept;
pub mod rule_emptied_limits;
pub mod schema_migrations;
pub mod seal;
pub mod server_products;
pub mod service;
pub mod session;
pub mod session_audit;
pub mod sql_guard;
pub mod sql_script;
pub mod stored_boolean;
pub mod stored_files;
pub mod table_permission;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod time_zones;
pub mod tls;
pub mod trial_features;
mod typed_columns;
pub mod typed_values;
pub mod unique_constraints;
pub mod unused_code_connections;
mod update_scope;
pub mod workspace_messaging;
pub mod writes_with_record;
pub mod written_rows;

pub use access_changes::{AccessChange, AccessChangeAnnouncer, AccessChangeRelay};
pub use baseline::{
    Baseline, BaselineStep, DatabaseState, TypeOrmMigration, DATA_MIGRATIONS_RUN_BY_THIS_RELEASE,
    DEFAULT_CHUNK_STATEMENTS,
};
pub use bridge_18x::{all_bridge_migrations, BridgeMigration, BridgeStep};
pub use bridge_custom::{backfill_incident_custom_field_variable_keys_on_pool, BridgeSqlParam};
pub use create_scope::PendingRecord;
pub use hooks::{
    CarryForward, CountBy, CreateBy, DeleteBy, FailedStatement, FindBy, HookContext,
    HookRegistryError, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgHookRegistry,
    StepFailure, StepsLeft, UpdateBy, WriteStep,
};
pub use id_values::invalid_id_in_query;
pub use labelled_references::LabelJoin;
pub use longest_texts::check_text_length;
pub use migration_lock::{AdvisoryLockPolicy, AdvisoryLockTimeout};
pub use milestones::{
    deterministic_uuid_v8, is_notification_delivered_status, ActivationMilestone,
    MilestoneAnalyticsEvent, MilestoneAnalyticsSink, ProjectMilestones, ProjectMilestonesRelay,
};
pub use owned_scope::{
    has_owners, leaves_reads_alone, narrows_records, owned_only_team_ids, owned_records_condition,
    owned_through, tables_owned_through, team_ids_of_owned_rows, OwnedThrough, RecordOwners,
    TableOwnedThrough, OWNED_THROUGH,
};
pub use pending_invitee_profiles::{
    ProfileReader, WithheldProfile, ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE,
    ACCOUNT_DATE_COLUMNS, ADDRESS_COLUMN, COLUMNS_ORDERED_AS_SHOWN,
    PROFILE_COLUMNS_SHOWN_ONCE_JOINED, USER_TABLE_NAME,
};
pub use permission_refresh::{PermissionRefreshRelay, PermissionRefresher};
pub use project_references::{
    describe_references, is_reference_refusal, project_reference_table, project_reference_tables,
    refusal_message, resolve_reference_id, resolve_reference_ids, unavailable_references,
    validate_references_belong_to_project, ProjectReferenceTable, ProjectReferenceWrite,
    ProjectScopedReference, ReferenceColumn, ReferenceWriteKind,
};
pub use query_timeout::{
    default_query_timeout, is_query_read_timeout, set_default_query_timeout, CancelOnTimeoutPool,
    PgConnFuture, TimedTransaction,
};
pub use release::{
    applied_rust_migrations, apply_pending_bridge_migrations, first_rust_migration_at,
    run_release_migrations, rust_schema_migrations,
};
pub use schema_migrations::{
    plan_schema_migrations, run_schema_migrations, run_schema_migrations_then,
    run_schema_migrations_with, BeforeApplying, MigrationOptions, SchemaMigrationPlan,
    SchemaMigrationReport, SendFuture, SqlMigration, StatementLockPolicy,
};
pub use sql_script::split_statements;

pub use criteria_switch::{reminder_rule_is_on_sql, REMINDER_RULE_TABLES};
pub use metadata::{
    can_show_markdown_files, custom_field_definition_table, find_column, find_link_table_relation,
    find_relation, find_table, is_count_by_group_column, is_excluded_for_read,
    is_owner_only_column, is_parent_read_optional, is_retired_column, is_scope_exempt_permission,
    is_server_owned_on_create, is_server_owned_on_update, join_table_columns, list_order_spec,
    list_relation_columns, markdown_columns, operational_wildcard_for, parent_access_rule,
    parent_list_rule, table_name_to_join_fk, target_table_of, BillingPlanGate,
    BillingPlanGateRegistry, ColumnBillingPlanGate, LinkTableRelation, ListOrderSpec,
    OwnerTableEntry, OwnerTableRegistry, ParentAccessRule, ParentListRule,
    TableBillingLeftoverPolicy, COUNT_BY_GROUP_COLUMN_TYPES, CUSTOM_FIELDS_COLUMN,
    CUSTOM_FIELD_RECORD_KINDS, EXCLUDED_COLUMNS_FOR_READ, LINK_TABLE_RELATIONS, LIST_ORDER_SPECS,
    NUMBERED_LIST_TABLES, OPERATIONAL_RESOURCE_WILDCARDS, OWNER_ONLY_COLUMNS, RETIRED_COLUMNS,
    SCHEMA_COLUMN_BILLING_GATES, SCHEMA_TABLE_BILLING_GATES, SCOPE_EXEMPT_PERMISSIONS,
    SYSTEM_SERVER_OWNED_COLUMNS,
};
pub use metrics::{count_statements, pool_snapshot};
pub use props::{
    holds_project_wide, DatabaseRequestType, DbError, InteractionProps, PermissionScope, PlanType,
    ProjectPlan, RequestOrigin, TakenBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType, WorkflowRunAsAudit, WriteSource,
    READ_ONLY_CREDENTIAL_MESSAGE, SSO_REQUIRED_MESSAGE,
};
pub use query::{
    column_expr_sql, compile_branches_where, compile_capped_count, compile_count_by_group,
    compile_delete, compile_insert, compile_m2m_batch_read, compile_paged_find,
    compile_paged_find_with_sort_keys, compile_sort, compile_sort_for, compile_sort_with_order,
    compile_update, compile_update_with_row_sql, decode_bytea_value, decode_pg_bytea_hex,
    escape_like_literal, extract_uuid, glob_to_like_pattern, holds_for_empty_column,
    is_virtual_column, quote_ident, quote_table_ident, sanitize_retired_query,
    sanitize_retired_select, sanitize_retired_sort, sanitize_select, select_column_sql,
    single_pk_lookup_id, unwrap_typed_wire_scalar, validate_uuid, virtual_column_sql, CompiledSql,
    FindStrategy, OwnerTables, PagedFindPlan, ParamBinder, RetiredQuerySanitization,
    ScopePredicate, ScopedQueryBranch, SelectPlan, SelectedRelation, SortDirection, SortItem,
    SortNulls, SqlParam, WhereOptions, COUNT_BY_GROUP_MAX_COLUMNS, COUNT_BY_GROUP_MAX_GROUPS,
    EXAMPLE_UUID, MAX_JSON_QUERY_KEYS, MAX_JSON_QUERY_KEY_LENGTH, MAX_JSON_QUERY_VALUES_PER_KEY,
    MAX_SELECT_DEPTH, MAX_WILDCARD_PATTERNS, MONOTONIC_UPDATED_AT_SQL, NUMERIC_TEXT_SQL_REGEX,
};
pub use rbac::{
    effective_column_permissions, effective_relation_permissions, plan_required_message,
    ColumnWithholdingPlan, EditionWriteGate, HeldPermissions, RbacCreateResult, RbacEngine,
    RbacQueryResult, RbacUpdateResult, MIN_ROTATED_SCIM_BEARER_TOKEN_LENGTH, PLAN_UNKNOWN_MESSAGE,
    SUBSCRIPTION_UNPAID_MESSAGE,
};
pub use read_audience::{AudienceCondition, NarrowedThrough, ReadAudience};
pub use read_audience_reader::{
    ReadAudienceOptions, ReadAudienceSubject, ReadNarrowingPermissions, ReadNarrowingRow,
};
pub use read_replica::{
    MarkingRealtimeEmitter, ReadReplicaFallbacks, ReadReplicaRouter, ReadReplicaRouting,
    ReadReplicaStats, ReplicaReads, LISTS_FROM_REPLICA_TABLES,
};
pub use record_actor::{RecordActor, RecordActorType, LAST_MODIFIED_COLUMNS};
pub use rehash_on_use::RehashOnUse;
pub use related_columns::{is_read_through_a_relation, is_sorted_by_through_a_relation};
pub use service::direct_writes::{make_update, OwnUpdate};
pub use service::found_out::{write_found, FoundOut, FoundRow};
pub use service::RecordChange;
pub use service::{
    bind_sqlx_params, can_emit_workflow_for_record, compile_list_lock, compile_list_write,
    compute_move_in_list, parse_list_changes, AggregateBy, AuditEmitter, AuditEvent, AuditUpdate,
    CountByGroupExecRequest, CountByGroupResult, CountByGroupRow, CountExecRequest, CountResult,
    CreateResult, DeleteExecRequest, DeleteExecResult, FindExecRequest, FindResult,
    InsertExecRequest, InsertExecResult, ListChange, ListChanges, ListPlace, LockListExecRequest,
    LockedList, M2mWrite, ModelEventEmitters, MoveInListResult, MovedRow, NamedSql, NoopPgHooks,
    OneRowOfWrite, PgDriverErrorInfo, PgExecutor, PgHooks, PgRow, PgService, PgServiceConfig,
    PostgresErrorTranslator, PubSubRealtimeEmitter, ReadCondition, RealtimeEvent,
    RealtimeEventEmitter, RealtimeWriteDecision, SignInSettingsClearedAudit, Slug, SqlxPgExecutor,
    ToldChange, UpdateExecRequest, WorkflowChange, WorkflowTriggerEmitter, WorkflowTriggerEvent,
    SLUG_SUFFIX_LENGTH, WORKFLOWS_OF_CHANGE_JOB,
};
#[cfg(any(test, feature = "testkit"))]
pub use service::{
    InMemoryPgExecutor, RecordingAuditEmitter, RecordingRealtimeEmitter, RecordingWorkflowEmitter,
};
pub use workspace_messaging::{
    NotPortedWorkspaceMessaging, WorkspaceMessaging, WorkspaceMessagingRelay,
};

pub use service::direct_writes::{
    announce_delete, announce_insert, announce_update, announce_upsert, install_server_service,
    server_service,
};

use async_trait::async_trait;
use migration_lock::{acquire_advisory_lock, release_advisory_lock, AdvisoryLockError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgPool};
use std::str::FromStr;
use std::time::Duration;
use thiserror::Error;

/// Exact Postgres session advisory lock ID matching `SchemaMigrationRunnerLock.ts`.
pub const SCHEMA_MIGRATION_ADVISORY_LOCK_ID: i64 = 8_029_466_109_966_647_299;
/// Exact Postgres session advisory lock ID matching `DataMigration.ts`.
pub const DATA_MIGRATION_ADVISORY_LOCK_ID: i64 = 8_029_466_109_966_647_297;
/// Exact Postgres session advisory lock ID of the Node release's startup migrations.
pub const STARTUP_MIGRATION_ADVISORY_LOCK_ID: i64 = 8_029_466_109_966_647_298;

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
    /// The baseline built into this release could not be read.
    #[error("the database baseline is broken: {0}")]
    InvalidBaseline(String),
    /// The list of migrations names one twice or is out of order.
    #[error("the schema migrations cannot run: {0}")]
    InvalidMigrationList(String),
    /// The database holds tables, and none of them is OneUptime's.
    #[error(
        "the database is not empty and is not a OneUptime database (it has no migrations table, and has tables such as {relations:?}); point OneUptime at an empty database or at its own"
    )]
    NotOneUptimeDatabase {
        /// A few of its tables.
        relations: Vec<String>,
    },
    /// An older release migrated the database, and its schema is behind this release's.
    #[error(
        "the database was last migrated by an older OneUptime release: {missing} of the schema migrations this release starts from have not been applied to it, the first {first_missing}. Upgrade to OneUptime 18.7.6 (the last v18 release) first and let its migrate job finish, then upgrade to this release"
    )]
    BehindBaseline {
        /// How many are missing.
        missing: usize,
        /// The first of them.
        first_missing: String,
    },
    /// Required baseline data migrations did not all run on the database.
    #[error(
        "required baseline data migrations have not all run on this database ({missing:?}); upgrade to OneUptime 18.7.6 (the last v18 release) first and let its migrate job finish, then upgrade to this release"
    )]
    DataMigrationsBehind {
        /// Those that have not run.
        missing: Vec<String>,
    },
    /// A run of another release stopped part way through applying its baseline.
    #[error(
        "a run of another OneUptime release stopped part way through creating this database (baseline {found}, this release's is {expected}); finish it with that release, or start again from an empty database"
    )]
    BaselineChanged {
        /// The baselines the database's progress table names.
        found: String,
        /// This release's.
        expected: String,
    },
    /// A statement of the baseline failed.
    #[error("statement {index} of the database baseline failed: {reason}: {statement}")]
    BaselineStatement {
        /// Its position in the baseline.
        index: usize,
        /// Its start.
        statement: String,
        /// What Postgres said.
        reason: String,
    },
    /// A statement of a schema migration failed.
    #[error("schema migration '{migration}' failed: {reason}: {statement}")]
    MigrationStatement {
        /// The migration.
        migration: String,
        /// The statement's start.
        statement: String,
        /// What Postgres said.
        reason: String,
    },
    /// Another process held the migration lock for the whole wait.
    #[error("{0}")]
    LockTimeout(AdvisoryLockTimeout),
    /// What runs before this release's schema migrations are applied
    /// refused them, saying why: none was applied
    /// ([`schema_migrations::run_schema_migrations_then`]).
    #[error("{0}")]
    BeforeApplying(String),
}

impl From<AdvisoryLockError> for PgError {
    fn from(err: AdvisoryLockError) -> Self {
        match err {
            AdvisoryLockError::Timeout(timeout) => Self::LockTimeout(timeout),
            AdvisoryLockError::Sqlx(err) => Self::Sqlx(err),
        }
    }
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
                // `lock_ms` is a numeric u64 from server config, not caller text.
                let sql = format!("SET lock_timeout = '{lock_ms}ms'");
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(conn).await?;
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
///
/// The script is split the way Postgres reads it, and what string constants
/// and dollar-quoted bodies say is not read as DDL.
pub fn validate_online_ddl(sql: &str) -> Vec<String> {
    let mut violations = Vec::new();
    for statement in split_statements(sql) {
        let upper = normalize_whitespace_upper(&sql_script::without_literals(&statement));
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

/// Idempotent Postgres data migration hook (`#13764`, matching `DataMigrationBase`).
#[async_trait]
pub trait PgDataMigration: Send + Sync {
    /// Unique stable name recorded in `"DataMigrations"`.
    fn name(&self) -> &str;
    /// Executes the idempotent migration against `pool`.
    async fn migrate(&self, pool: &PgPool) -> Result<(), String>;
}

/// Runs unexecuted `PgDataMigration` hooks in order under advisory lock
/// `DATA_MIGRATION_ADVISORY_LOCK_ID` (`8029466109966647297`), which the
/// Node release's data migrations hold too, and records each in
/// `"DataMigrations"` as the Node release does.
pub fn run_data_migrations<'a>(
    pool: &'a PgPool,
    migrations: &'a [&'a dyn PgDataMigration],
) -> SendFuture<'a, Result<Vec<String>, PgError>> {
    run_data_migrations_with(pool, migrations, AdvisoryLockPolicy::migrations())
}

/// `run_data_migrations`, waiting for the lock as `policy` says.
pub fn run_data_migrations_with<'a>(
    pool: &'a PgPool,
    migrations: &'a [&'a dyn PgDataMigration],
    policy: AdvisoryLockPolicy,
) -> SendFuture<'a, Result<Vec<String>, PgError>> {
    Box::pin(run_data_migrations_locking(pool, migrations, policy))
}

async fn run_data_migrations_locking(
    pool: &PgPool,
    migrations: &[&dyn PgDataMigration],
    policy: AdvisoryLockPolicy,
) -> Result<Vec<String>, PgError> {
    let mut lock_conn = pool.acquire().await?.detach();
    acquire_advisory_lock(&mut lock_conn, DATA_MIGRATION_ADVISORY_LOCK_ID, policy).await?;

    let result = run_data_migrations_locked(pool, migrations).await;

    release_advisory_lock(&mut lock_conn, DATA_MIGRATION_ADVISORY_LOCK_ID).await;
    let _ = lock_conn.close().await;
    result
}

async fn run_data_migrations_locked(
    pool: &PgPool,
    migrations: &[&dyn PgDataMigration],
) -> Result<Vec<String>, PgError> {
    let mut executed = Vec::new();
    for mig in migrations {
        let already: Option<bool> = sqlx::query_scalar(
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
            r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt", "createdByActorType")
               VALUES (1, $1, TRUE, NOW(), 'System')"#,
        )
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
    use std::time::Duration;

    #[test]
    fn online_ddl_guard_catches_blocking_ddl_and_allows_safe_online_ddl() {
        let safe_sql = r#"
            -- Safe online DDL statements
            CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_jobs_queue ON "ou_jobs" ("queue");
            CREATE   INDEX
                CONCURRENTLY idx_spaced ON "ou_jobs" ("runAt");
            DROP INDEX CONCURRENTLY IF EXISTS idx_old;
            ALTER TABLE "Project" ADD CONSTRAINT fk_test FOREIGN KEY ("_id") REFERENCES "User"("_id") NOT VALID;
            ALTER TABLE "Project" ADD CONSTRAINT chk_name CHECK ("name" <> '') NOT VALID;
            ALTER TABLE "Project" ADD COLUMN "tag" VARCHAR(50) DEFAULT 'default';
            ALTER TABLE "Project" ADD COLUMN "note" TEXT DEFAULT ' SET NOT NULL; CREATE INDEX x ON y (z)';
            CREATE FUNCTION f() RETURNS void LANGUAGE sql AS $$ CREATE INDEX i ON t (c); $$;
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
        assert_eq!(validate_online_ddl(unsafe_sql).len(), 7);
        assert_eq!(truncate_stmt("short"), "short");
        assert_eq!(truncate_stmt(&"a".repeat(200)).len(), 96);
        assert!(truncate_stmt(&format!("{}é", "a".repeat(95))).len() <= 96);
        assert_eq!(truncate_stmt(""), "");
    }

    #[test]
    fn errors_say_what_to_do() {
        let lock = AdvisoryLockTimeout {
            lock_id: SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
            waited: Duration::from_secs(1),
            holder: None,
        };
        let cases: Vec<(PgError, &str)> = vec![
            (PgError::Sqlx(sqlx::Error::PoolClosed), "postgres error"),
            (
                PgError::OnlineDdlViolation {
                    migration: "M1".into(),
                    violations: vec!["v".into()],
                },
                "OnlineDdl violation in migration 'M1'",
            ),
            (
                PgError::DataMigrationFailed {
                    name: "D".into(),
                    reason: "r".into(),
                },
                "data migration 'D' failed: r",
            ),
            (PgError::InvalidBaseline("x".into()), "baseline is broken: x"),
            (PgError::InvalidMigrationList("y".into()), "cannot run: y"),
            (
                PgError::NotOneUptimeDatabase {
                    relations: vec!["orders".into()],
                },
                "not a OneUptime database",
            ),
            (
                PgError::BehindBaseline {
                    missing: 2,
                    first_missing: "A1".into(),
                },
                "2 of the schema migrations this release starts from have not been applied to it, the first A1",
            ),
            (
                PgError::DataMigrationsBehind {
                    missing: vec!["Seed".into()],
                },
                "data migrations have not all run",
            ),
            (
                PgError::BaselineChanged {
                    found: "f".into(),
                    expected: "e".into(),
                },
                "(baseline f, this release's is e)",
            ),
            (
                PgError::BaselineStatement {
                    index: 4,
                    statement: "CREATE".into(),
                    reason: "boom".into(),
                },
                "statement 4 of the database baseline failed: boom: CREATE",
            ),
            (
                PgError::MigrationStatement {
                    migration: "M2".into(),
                    statement: "ALTER".into(),
                    reason: "bad".into(),
                },
                "schema migration 'M2' failed: bad: ALTER",
            ),
            (PgError::LockTimeout(lock.clone()), "gave up after 1 s"),
        ];
        for (error, expected) in cases {
            let text = error.to_string();
            assert!(text.contains(expected), "{text}");
        }
        assert!(matches!(
            PgError::from(AdvisoryLockError::Timeout(lock)),
            PgError::LockTimeout(_)
        ));
        assert!(matches!(
            PgError::from(AdvisoryLockError::Sqlx(sqlx::Error::PoolClosed)),
            PgError::Sqlx(_)
        ));
        assert!(matches!(
            PgError::from(sqlx::Error::PoolTimedOut),
            PgError::Sqlx(_)
        ));
    }

    #[tokio::test]
    async fn pools_connect_with_a_lock_timeout() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = PgPoolConfig::new("not-a-valid-postgres-url");
        assert_eq!(cfg.max_connections, 20);
        assert_eq!(cfg.lock_timeout_ms, 3_000);
        assert_eq!(cfg.acquire_timeout, Duration::from_secs(10));
        assert!(connect_pool(&cfg).await.is_err());

        let mut unreachable = PgPoolConfig::new("postgres://u:p@127.0.0.1:1/db");
        unreachable.acquire_timeout = Duration::from_millis(50);
        assert!(connect_pool(&unreachable).await.is_err());

        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let mut config = PgPoolConfig::new(db.url());
        config.lock_timeout_ms = 1_234;
        let pool = connect_pool(&config).await?;
        let lock_timeout: String = sqlx::query_scalar("SHOW lock_timeout")
            .fetch_one(&pool)
            .await?;
        assert_eq!(lock_timeout, "1234ms");
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn runners_report_an_unreachable_server() -> Result<(), Box<dyn std::error::Error>> {
        let lazy = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://u:p@127.0.0.1:1/db")?;
        assert!(matches!(
            run_schema_migrations(&lazy, &[]).await,
            Err(PgError::Sqlx(_))
        ));
        let baseline = Baseline::embedded()?;
        assert!(matches!(
            plan_schema_migrations(&lazy, baseline, &[]).await,
            Err(PgError::Sqlx(_))
        ));
        assert!(matches!(
            run_data_migrations(&lazy, &[]).await,
            Err(PgError::Sqlx(_))
        ));
        let blocking = SqlMigration {
            timestamp: 1,
            name: "Blocking1".into(),
            sql: "CREATE INDEX i ON t (c)".into(),
            non_transactional: false,
        };
        // Refused before any connection is made.
        assert!(matches!(
            run_schema_migrations(&lazy, std::slice::from_ref(&blocking)).await,
            Err(PgError::OnlineDdlViolation { .. })
        ));
        assert!(matches!(
            plan_schema_migrations(&lazy, baseline, &[blocking]).await,
            Err(PgError::OnlineDdlViolation { .. })
        ));
        Ok(())
    }
}
