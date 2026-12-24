//! PostgreSQL & ClickHouse-backed Enterprise Governance stores, `PgAuditLogRecorder`,
//! `PostgresBackupTools` (`pg_dump`/`pg_restore`), live AdminHealth console, and per-area
//! HTTP routers.
//!
//! Reads and writes Node's exact tables: `GlobalConfig`, `Project`, `User`, `UserSession`,
//! `Team`, `TeamMember`, `TeamComplianceSetting`, `AuditLogExport`, `BackupSetting`,
//! `BackupRun`, `CustomNotificationChannel`, `UserNotificationRule`, and ClickHouse
//! `AuditLogV2`.

use crate::audit_export::{
    build_session_audit_changes, build_sign_in_failure_changes, infer_root_resource_column,
    is_audit_secret_column, is_operation_excluded_from_audit, resource_name_columns_for_table,
    resource_name_relation, AUDIT_NAME_LIKE_COLUMNS,
};
use crate::license::{EnterpriseFeature, LicenseProvider};
use async_trait::async_trait;
use axum::http::HeaderMap;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::session_audit::{session_events, SessionKind};
use ou_auth::session_length::{SessionEndReason, SessionLengths};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_db_pg::session_audit::{SessionAuditEvent, SessionOwner, SignInFailureAuditEvent};
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, AuditUpdate, DbError, HookContext, HookRegistryError,
    ModelHooks, OnDelete, OnUpdate, PgHookRegistry, SignInSettingsClearedAudit,
};
use ou_http_kit::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use ou_workers::consumers::audit_log_write::{audit_log_write_job, store_audit_log_entries};
use parking_lot::RwLock;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

mod audited_fields;
mod branding_help;
mod columns_in_words;
mod entry_values;
mod leaving_entries;
mod routes;
mod settings_cache;
mod store_and_export;
use audited_fields::{is_personal, AuditedFields, Held};
pub use branding_help::ShownBranding;
use columns_in_words::InWords;
use entry_values::{is_same, marked, told_change, told_value};
pub use routes::*;
pub use settings_cache::{
    GOVERNANCE_SETTINGS_CACHE_TTL_MS, GOVERNANCE_SETTINGS_FAILURE_BACKOFF_MS,
};
pub use store_and_export::*;

fn gov_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// ClickHouse distributed table storing immutable audit log entries.
pub const AUDIT_LOG_CH_TABLE: &str = "AuditLogV2";

/// How many entries one job of the audit log's queue holds at most
/// (`AuditLogWriteQueue.MAX_ENTRIES_PER_JOB`).
const MAX_ENTRIES_PER_JOB: usize = 100;

/// How long a change waits for ClickHouse to take its entries, when the queue did not.
const STORED_DIRECTLY_WITHIN: Duration = Duration::from_secs(5);

/// Minimum audit log retention in days (`AuditLogRetention.ts`).
pub const MIN_AUDIT_RETENTION_DAYS: i64 = 7;

/// Maximum audit log retention in days (`AuditLogRetention.ts`).
pub const MAX_AUDIT_RETENTION_DAYS: i64 = 180;

/// Project table name registered for audit settings cache invalidation.
pub const PROJECT_TABLE: &str = "Project";

/// Exact Node `SessionEndCause.Expired` revoked reason (`SESSION_END_CAUSE_REVOKED_REASONS`).
pub const SESSION_EXPIRED_REVOKED_REASON: &str = "Refresh token expired";

/// Node `SESSIONS_RAN_OUT_LOOKBACK_IN_HOURS` (`UserSessionService.ts`): never backfill
/// `SessionTimeout` entries for sessions that expired more than 24 hours ago.
pub const SESSIONS_RAN_OUT_LOOKBACK_HOURS: i64 = 24;

/// Node `IDLE_TIMEOUT_SWEEP_MARGIN_IN_MINUTES`: extra 30-minute grace before revoking an idle
/// browser session (`UserSessionService.ts:1126-1228`, `#14489` #10).
pub const IDLE_TIMEOUT_SWEEP_MARGIN_MINUTES: i64 = 30;

/// Redaction placeholder matching Node's `AUDIT_LOG_REDACTED_VALUE`.
pub const AUDIT_LOG_REDACTED_VALUE: &str = "[REDACTED]";

/// Candidate display-name columns checked after `TableDescriptor.display_name_column`
/// (`AUDIT_LOG_NAME_COLUMNS`).
const AUDIT_NAME_CANDIDATES: &[&str] = &["name", "title", "displayName"];

/// Shared cell pointing to the active [`PgAuditLogRecorder`] so `Project` write hooks can
/// invalidate cached audit settings immediately on update/delete.
#[derive(Default)]
pub struct PgAuditRecorderCell {
    inner: RwLock<Option<Arc<PgAuditLogRecorder>>>,
}

impl fmt::Debug for PgAuditRecorderCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAuditRecorderCell")
            .field("configured", &self.inner.read().is_some())
            .finish()
    }
}

impl PgAuditRecorderCell {
    /// Stores the process-wide [`PgAuditLogRecorder`].
    pub fn set(&self, recorder: Arc<PgAuditLogRecorder>) {
        *self.inner.write() = Some(recorder);
    }

    /// Returns the stored [`PgAuditLogRecorder`], if initialized.
    pub fn get(&self) -> Option<Arc<PgAuditLogRecorder>> {
        self.inner.read().clone()
    }
}

/// `ModelHooks` on `"Project"` that immediately invalidates [`PgAuditLogRecorder`]'s
/// per-project settings cache on update or delete so toggling `enableAuditLogs` takes
/// effect on the very next write (without waiting for the 60s cache TTL).
#[derive(Debug)]
pub struct PgAuditProjectHook {
    cell: Arc<PgAuditRecorderCell>,
}

impl PgAuditProjectHook {
    /// Creates a hook bound to `cell`.
    pub fn new(cell: Arc<PgAuditRecorderCell>) -> Self {
        Self { cell }
    }
}

#[async_trait]
impl ModelHooks for PgAuditProjectHook {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(recorder) = self.cell.get() {
            for &project_id in updated_ids {
                recorder.invalidate_project_settings(project_id);
            }
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(recorder) = self.cell.get() {
            for &project_id in deleted_ids {
                recorder.invalidate_project_settings(project_id);
            }
        }
        Ok(())
    }
}

/// Registers Enterprise governance model hooks (`Project` audit cache invalidation).
pub fn register_governance_model_hooks(
    registry: &mut PgHookRegistry,
    audit_cell: Arc<PgAuditRecorderCell>,
) -> Result<(), HookRegistryError> {
    registry.register_additional(PROJECT_TABLE, Arc::new(PgAuditProjectHook::new(audit_cell)))
}

fn is_unreadable_column(col: &PgColumnDescriptor) -> bool {
    col.has_declared_access_control() && col.read_permissions().is_empty()
}

fn is_redacted_column(table_name: &str, col: &PgColumnDescriptor) -> bool {
    is_audit_secret_column(table_name, col.name, Some(col))
}

/// The records `value` names, each by its id and by its name where the change says it, whatever
/// else a request sent of them (`AuditLogRecorder.serializeRelationReference`).
fn reference_of(value: &Value) -> Value {
    let (id, name) = match value {
        Value::Null => return Value::Null,
        Value::Array(records) => return Value::Array(records.iter().map(reference_of).collect()),
        Value::Object(record) => {
            let id = record.get("_id").or(record.get("id"));
            (id, record.get("name"))
        }
        id => (Some(id), None),
    };
    let said = [("_id", id), ("name", name)];
    let said = said.map(|(field, it)| Some((field.to_string(), it?.clone())));
    Value::Object(said.into_iter().flatten().collect())
}

/// A field that changed from `was` to `is`, as an entry holds it; nothing where what is told of it
/// stayed the same.
fn changed_field(
    table_name: &str,
    field: &str,
    held: Held,
    [was, is]: [&Value; 2],
) -> Option<Value> {
    if is_same(was, is) {
        return None;
    }
    let told = |tell: fn(&Value) -> Value| serde_json::json!({ "field": field, "oldValue": tell(was), "newValue": tell(is) });
    match (held, InWords::of(table_name, field)) {
        (Held::Marker, _) => Some(told(marked)),
        (Held::Reference, _) => Some(told(reference_of)),
        (Held::Value, Some(words)) => words.told_change(field, was, is),
        (Held::Value, None) => Some(told_change(field, was, is)),
    }
}

/// A field of a record that was created or deleted, as an entry holds it under `side`.
fn held_field(table_name: &str, field: &str, held: Held, side: &str, value: &Value) -> Value {
    let words = InWords::of(table_name, field).filter(|_| held == Held::Value);
    if let Some(words) = words {
        let (size, steps) = (words.size(value), words.steps(value));
        return serde_json::json!({ "field": field, side: size, "summary": steps });
    }
    let value = match held {
        Held::Marker => marked(value),
        Held::Reference => reference_of(value),
        Held::Value => told_value(value),
    };
    serde_json::json!({ "field": field, side: value })
}

/// Resolves `(resource_type, resource_name, root_resource_type, root_resource_id)` from
/// schema metadata and a PostgreSQL row snapshot using Node's exact `AUDIT_LOG_ROOT_RESOURCE_TABLES`
/// and `inferRootResource` rules (`#14481` Finding 3). A row with no name of its own is named
/// after the person, or the other record, it is about, where `row` holds what its relations name;
/// one that only its own person may read is not named.
pub fn resolve_audit_resource_metadata(
    table: Option<&PgTableDescriptor>,
    table_name: &str,
    record_id: &str,
    row: Option<&Map<String, Value>>,
) -> (String, Option<String>, String, String) {
    let resource_type = table
        .map(|t| t.singular_name.to_string())
        .unwrap_or_else(|| table_name.to_string());

    let named_row = row.filter(|_| !table.is_some_and(is_personal));
    let resource_name = named_row.and_then(|map| {
        let mut candidates: Vec<&str> = Vec::new();
        if let Some(display_col) = table.and_then(|t| t.display_name_column) {
            candidates.push(display_col);
        }
        candidates.extend_from_slice(AUDIT_NAME_CANDIDATES);
        if let Some(custom) = resource_name_columns_for_table(table_name) {
            candidates.extend_from_slice(custom);
        }
        candidates.extend_from_slice(AUDIT_NAME_LIKE_COLUMNS);
        for field in candidates {
            let col = table.and_then(|t| t.find_column(field));
            if col.is_some_and(|c| is_unreadable_column(c) || is_redacted_column(table_name, c)) {
                continue;
            }
            if let Some(text) = map
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(text.to_string());
            }
        }
        let named_after = map.get(resource_name_relation(table?)?)?;
        let name = named_after.get("name").and_then(Value::as_str);
        name.map(str::to_string)
    });

    let root = table.zip(row).and_then(|(t, map)| {
        let (target_type, fk_col) = infer_root_resource_column(t)?;
        let fk_val = map
            .get(fk_col)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        Some((target_type.to_string(), fk_val.to_string()))
    });

    let (root_type, root_id) =
        root.unwrap_or_else(|| (resource_type.clone(), record_id.to_string()));
    (resource_type, resource_name, root_type, root_id)
}

/// Builds redacted Node-format audit `changes` JSON entries for `Create`, `Update`, or `Delete`,
/// skipping volatile/unreadable/reported/worker-timestamp columns and telling large values by what
/// changed in them.
pub fn build_redacted_audit_changes(
    action: &str,
    table: Option<&PgTableDescriptor>,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> Vec<Value> {
    build_redacted_audit_changes_including(action, table, before, after, &[])
}

/// [`build_redacted_audit_changes`], the `include_columns` recorded even where the audit defaults
/// leave them out because only OneUptime writes them (Node's `includeColumns`): a write
/// OneUptime made for a person names the columns that say what they did.
pub fn build_redacted_audit_changes_including(
    action: &str,
    table: Option<&PgTableDescriptor>,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
    include_columns: &[&str],
) -> Vec<Value> {
    let fields = AuditedFields::of(table, include_columns);
    let table_name = table.map_or("", |table| table.table_name);
    let mut changes = Vec::new();

    if action == "Update" {
        // Which of the record's values are new, only both sides can say.
        let (Some(old_map), Some(new_map)) = (before, after) else {
            return changes;
        };
        let mut keys: BTreeSet<&str> = old_map.keys().map(String::as_str).collect();
        keys.extend(new_map.keys().map(String::as_str));
        for key in keys {
            let Some(held) = fields.held(key) else {
                continue;
            };
            let sides = [old_map, new_map].map(|side| side.get(key).unwrap_or(&Value::Null));
            changes.extend(changed_field(table_name, key, held, sides));
        }
        return changes;
    }

    let (snapshot, value_key) = if action == "Delete" {
        (before.or(after), "oldValue")
    } else {
        (after.or(before), "newValue")
    };
    if let Some(map) = snapshot {
        let keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
        for key in keys {
            let raw = &map[key];
            let Some(held) = fields.held(key).filter(|_| !raw.is_null()) else {
                continue;
            };
            changes.push(held_field(table_name, key, held, value_key, raw));
        }
    }
    changes
}

/// Maximum statement text length returned per query by `GET /admin/health/postgres-activity`.
pub const ACTIVITY_QUERY_TEXT_LENGTH: i32 = 500;

/// Row returned from `pg_stat_activity` for `activeQueries`.
pub type PgActiveQueryRow = (
    i32,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

/// Row returned from `pg_stat_activity` + `pg_blocking_pids()` for `blockedSessions`.
pub type PgBlockedSessionRow = (
    i32,
    Option<String>,
    Option<i64>,
    Option<String>,
    i32,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Row returned from `pg_stat_statements` for `topStatements`.
pub type PgTopStatementRow = (
    Option<String>,
    i64,
    Option<i64>,
    Option<f64>,
    Option<i64>,
    i64,
    Option<f64>,
);

/// Row returned from `pg_stat_progress_vacuum` for `vacuumProgress`.
pub type PgVacuumProgressRow = (
    i32,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<f64>,
);

fn non_empty_opt(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

/// Maps one `pg_stat_activity` row into the `activeQueries` JSON object expected by `PostgresCluster.tsx`.
pub fn format_pg_active_query(row: PgActiveQueryRow) -> serde_json::Value {
    let (
        pid,
        username,
        application_name,
        client_addr,
        state,
        wait_event_type,
        wait_event,
        query_age_seconds,
        transaction_age_seconds,
        query,
    ) = row;
    serde_json::json!({
        "pid": pid,
        "username": non_empty_opt(username),
        "applicationName": non_empty_opt(application_name),
        "clientAddr": non_empty_opt(client_addr),
        "state": non_empty_opt(state),
        "waitEventType": non_empty_opt(wait_event_type),
        "waitEvent": non_empty_opt(wait_event),
        "queryAgeSeconds": query_age_seconds,
        "transactionAgeSeconds": transaction_age_seconds,
        "query": non_empty_opt(query),
    })
}

/// Maps one lock-blocking pair row into the `blockedSessions` JSON object expected by `PostgresCluster.tsx`.
pub fn format_pg_blocked_session(row: PgBlockedSessionRow) -> serde_json::Value {
    let (
        blocked_pid,
        blocked_user,
        blocked_for_seconds,
        blocked_query,
        blocking_pid,
        blocking_user,
        blocking_state,
        blocking_query,
    ) = row;
    serde_json::json!({
        "blockedPid": blocked_pid,
        "blockedUser": non_empty_opt(blocked_user),
        "blockedForSeconds": blocked_for_seconds,
        "blockedQuery": non_empty_opt(blocked_query),
        "blockingPid": blocking_pid,
        "blockingUser": non_empty_opt(blocking_user),
        "blockingState": non_empty_opt(blocking_state),
        "blockingQuery": non_empty_opt(blocking_query),
    })
}

/// Maps one `pg_stat_statements` row into the `topStatements` JSON object expected by `PostgresCluster.tsx`.
pub fn format_pg_top_statement(row: PgTopStatementRow) -> serde_json::Value {
    let (query, calls, total_ms, mean_ms, max_ms, rows, cache_hit_ratio) = row;
    serde_json::json!({
        "query": non_empty_opt(query),
        "calls": calls,
        "totalMilliseconds": total_ms,
        "meanMilliseconds": mean_ms,
        "maxMilliseconds": max_ms,
        "rows": rows,
        "cacheHitRatio": cache_hit_ratio,
    })
}

/// Maps one `pg_stat_progress_vacuum` row into the `vacuumProgress` JSON object expected by `PostgresCluster.tsx`.
pub fn format_pg_vacuum_progress(row: PgVacuumProgressRow) -> serde_json::Value {
    let (pid, table_name, phase, heap_blks_total, heap_blks_scanned, percent_scanned) = row;
    serde_json::json!({
        "pid": pid,
        "tableName": non_empty_opt(table_name),
        "phase": non_empty_opt(phase),
        "heapBlocksTotal": heap_blks_total,
        "heapBlocksScanned": heap_blks_scanned,
        "percentScanned": percent_scanned,
    })
}

/// Converts a `pg_stat_statements` query outcome into `(statementsAvailable, topStatements)`.
pub fn map_pg_statements_result(
    result: Result<Vec<PgTopStatementRow>, sqlx::Error>,
) -> (bool, Vec<serde_json::Value>) {
    match result {
        Ok(rows) => (
            true,
            rows.into_iter().map(format_pg_top_statement).collect(),
        ),
        Err(_) => (false, Vec::new()),
    }
}

/// Project settings cache TTL in `PgAuditLogRecorder` (60s).
const AUDIT_PROJECT_CACHE_TTL_SECS: i64 = 60;

// ============================================================================
// PgAuditLogRecorder (PG settings + ClickHouse AuditLogV2 + AuditEmitter)
// ============================================================================

#[derive(Debug, Clone)]
struct CachedAuditProjectSettings {
    enable_audit_logs: bool,
    retention_days: i64,
    store_system_events: bool,
    plan_name: Option<String>,
    cached_at: DateTime<Utc>,
}

/// What an entry stores of what a workflow's step ran as, and with whose permissions
/// (`WorkflowRunAsAuditColumns`, #9766), each in its own column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WorkflowRunAsColumns<'a> {
    run_as: Option<&'a str>,
    custom_role_name: Option<&'a str>,
    giver_user_id: Option<&'a str>,
    giver_api_key_id: Option<&'a str>,
    giver_name: Option<&'a str>,
}

impl<'a> WorkflowRunAsColumns<'a> {
    /// Only what `event` says (`getWorkflowRunAsAuditColumns`): nothing for one no workflow
    /// made, or whose Run As is none there is. A role's name only beside a custom role, a giver
    /// only beside Project Owner or a role, and an API key in place of a person, whose
    /// permissions the run did not ask for then.
    fn of(event: &'a AuditEvent) -> Self {
        let ran_as = event.workflow_run_as_audit.as_ref();
        let Some(ran_as) = ran_as.filter(|_| event.actor_type == "Workflow") else {
            return Self::default();
        };
        let said = |value: &'a Option<String>| {
            let value = value.as_deref().map(str::trim);
            value.filter(|value| !value.is_empty())
        };
        match ran_as.run_as.as_str() {
            "" | "Default" => Self {
                run_as: Some("Default"),
                ..Self::default()
            },
            run_as @ ("ProjectOwner" | "CustomRole") => {
                let giver_api_key_id = said(&ran_as.given_by_api_key_id);
                Self {
                    run_as: Some(run_as),
                    custom_role_name: said(&ran_as.custom_role_name)
                        .filter(|_| run_as == "CustomRole"),
                    giver_user_id: said(&ran_as.given_by_user_id)
                        .filter(|_| giver_api_key_id.is_none()),
                    giver_api_key_id,
                    giver_name: said(&ran_as.given_by_name),
                }
            }
            _ => Self::default(),
        }
    }
}

/// ClickHouse/PostgreSQL-backed Enterprise audit log recorder (`ee/Server/AuditLog/AuditLogRecorder.ts`).
///
/// Implements [`ou_db_pg::AuditEmitter`] so every `PgService` write on `@EnableAuditLog`
/// tables records redacted, retention-stamped rows, which a worker stores in ClickHouse's
/// `AuditLogV2`.
pub struct PgAuditLogRecorder {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    license: Arc<LicenseProvider>,
    is_billing_enabled: AtomicBool,
    project_cache: RwLock<HashMap<Uuid, CachedAuditProjectSettings>>,
}

impl fmt::Debug for PgAuditLogRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAuditLogRecorder")
            .field(
                "is_billing_enabled",
                &self.is_billing_enabled.load(Ordering::Relaxed),
            )
            .field("cached_projects", &self.project_cache.read().len())
            .finish_non_exhaustive()
    }
}

impl PgAuditLogRecorder {
    /// Creates a new `PgAuditLogRecorder` over PostgreSQL, ClickHouse, and `license`.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        license: Arc<LicenseProvider>,
        is_billing_enabled: bool,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            license,
            is_billing_enabled: AtomicBool::new(is_billing_enabled),
            project_cache: RwLock::new(HashMap::new()),
        }
    }

    /// Updates billing mode once process environment is initialized.
    pub fn set_billing_enabled(&self, enabled: bool) {
        self.is_billing_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Invalidates cached audit settings for `project_id`.
    pub fn invalidate_project_settings(&self, project_id: Uuid) {
        self.project_cache.write().remove(&project_id);
    }

    async fn load_project_settings(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<CachedAuditProjectSettings>, sqlx::Error> {
        if let Some(cached) = self.project_cache.read().get(&project_id).cloned() {
            if (now - cached.cached_at).num_seconds() < AUDIT_PROJECT_CACHE_TTL_SECS {
                return Ok(Some(cached));
            }
        }
        let row: Option<(bool, i32, bool, Option<String>)> = sqlx::query_as(
            r#"SELECT "enableAuditLogs", "auditLogsRetentionInDays",
                      "storeSystemEventsInAuditLogs", "planName"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((enable, retention, store_system, plan_name)) = row else {
            return Ok(None);
        };
        let settings = CachedAuditProjectSettings {
            enable_audit_logs: enable,
            retention_days: i64::from(retention)
                .clamp(MIN_AUDIT_RETENTION_DAYS, MAX_AUDIT_RETENTION_DAYS),
            store_system_events: store_system,
            plan_name,
            cached_at: now,
        };
        self.project_cache
            .write()
            .insert(project_id, settings.clone());
        Ok(Some(settings))
    }

    async fn is_eligible(
        &self,
        settings: &CachedAuditProjectSettings,
        is_system_event: bool,
        now: DateTime<Utc>,
    ) -> bool {
        let edition_ok = if self.is_billing_enabled.load(Ordering::Relaxed) {
            settings.plan_name.as_deref() == Some("Enterprise")
        } else {
            self.license
                .is_feature_active(EnterpriseFeature::AuditLogs, now)
                .await
        };
        edition_ok
            && settings.enable_audit_logs
            && (!is_system_event || settings.store_system_events)
    }

    async fn lookup_user(&self, user_id: Uuid) -> (Option<String>, Option<String>) {
        let row: Option<(Option<String>, String)> = sqlx::query_as(
            r#"SELECT name, email FROM "User" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        match row {
            Some((name, email)) => (name, Some(email)),
            None => (None, None),
        }
    }

    async fn fetch_row_snapshot(
        &self,
        table: &PgTableDescriptor,
        record_id: Uuid,
    ) -> Option<Map<String, Value>> {
        let sql = format!(
            r#"SELECT row_to_json(t) FROM "{}" t WHERE _id = $1 LIMIT 1"#,
            table.table_name
        );
        let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(record_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
        row.and_then(|v| v.as_object().cloned())
    }

    /// Queues entries for a worker to store, so that the change or the sign-in they tell of does
    /// not wait for ClickHouse (#17261; Node's `AuditLogWriteQueue.add`). Those the queue does
    /// not take are stored here and now, as a worker would, within [`STORED_DIRECTLY_WITHIN`].
    async fn write_audit_rows(&self, rows: &[Value]) -> Result<(), String> {
        let jobs = rows.chunks(MAX_ENTRIES_PER_JOB).map(audit_log_write_job);
        let jobs: Vec<EnqueueJob> = jobs.collect();
        let queue = PgJobQueue::new(self.pool.clone());
        let Err(refusal) = queue.enqueue_many(&jobs).await else {
            return Ok(());
        };
        let storing = async {
            for job in &jobs {
                store_audit_log_entries(&self.clickhouse, &job.payload, 1).await?;
            }
            Ok::<_, ClickHouseError>(())
        };
        let problem = match tokio::time::timeout(STORED_DIRECTLY_WITHIN, storing).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(err)) => err.to_string(),
            Err(_) => "ClickHouse did not answer in time".to_string(),
        };
        Err(format!(
            "{} entries could be neither queued ({refusal}) nor stored ({problem})",
            rows.len()
        ))
    }

    /// Evaluates eligibility and queues one ClickHouse `AuditLogV2` row for `event`,
    /// enriching `resourceType` (singular display name), `resourceName`, `rootResourceType`,
    /// `rootResourceId`, and redacted `changes` from the schema descriptor and PG row.
    pub async fn record_event(
        &self,
        event: &AuditEvent,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.record_event_with_before(event, None, now).await
    }

    /// Evaluates eligibility and queues one ClickHouse `AuditLogV2` row for `event` using
    /// an optional `before` row snapshot to compute exact per-column `oldValue`/`newValue` diffs.
    pub async fn record_event_with_before(
        &self,
        event: &AuditEvent,
        before: Option<&Map<String, Value>>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.record_event_with_changes(event, before, None, now)
            .await
    }

    /// Records an Update a write OneUptime made for a person round the database's hooks (Node's
    /// `AuditLogRecorder.recordUpdate`): its changes are the columns `update.after` holds, from
    /// their values in `update.before`, its `include_columns` recorded even where the audit
    /// defaults leave them out. Nothing is written when it changed nothing the audit trail
    /// tracks, nor of a table whose updates it leaves out - unless the write names its columns, as
    /// one does that a person asked for and that records itself.
    pub async fn record_update_event(
        &self,
        update: &AuditUpdate,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let include_columns: Vec<&str> =
            update.include_columns.iter().map(String::as_str).collect();
        if include_columns.is_empty()
            && is_operation_excluded_from_audit(&update.event.table_name, "Update")
        {
            return Ok(false);
        }
        let changes = build_redacted_audit_changes_including(
            "Update",
            find_table(&update.event.table_name),
            Some(&update.before),
            Some(&update.after),
            &include_columns,
        );
        if changes.is_empty() {
            return Ok(false);
        }
        self.record_event_with_changes(&update.event, Some(&update.before), Some(changes), now)
            .await
    }

    /// Records `event`, its changes the ones given, else those between `before` and the record as
    /// it is now. Whoever tells of a change decides that it is recorded: the database's writes tell
    /// of the tables that have an audit log, and a route of what it wants kept of another. An
    /// update that comes without its earlier values is recorded as made, with no changes: which of
    /// the record's values are new, nothing says.
    async fn record_event_with_changes(
        &self,
        event: &AuditEvent,
        before: Option<&Map<String, Value>>,
        given_changes: Option<Vec<Value>>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let action = normalize_audit_action(&event.operation);
        // A packet capture asked to stop, which its route records itself: the one update of a
        // capture that is told without what it changed (`PacketCaptureService.requestStop`).
        let is_stopped_capture = event.table_name == "PacketCapture" && action == "Update";
        if given_changes.is_none()
            && !is_stopped_capture
            && is_operation_excluded_from_audit(&event.table_name, action)
        {
            return Ok(false);
        }

        let table = find_table(&event.table_name);
        // Nothing is left to read of a deleted record that came with what it held.
        let is_told = action == "Delete" && before.is_some();
        let current_row = match (table, Uuid::parse_str(&event.record_id).ok()) {
            (Some(t), Some(rid)) if !is_told => self.fetch_row_snapshot(t, rid).await,
            _ => None,
        };
        // Told of a table without an audit log, for no record it has and with nothing that changed:
        // a person's paging ladder saved as a whole, told by the person's id.
        let is_of_nothing = given_changes.is_none() && before.is_none() && current_row.is_none();
        let has_audit_log = table.is_none_or(|it| it.enable_audit_log);
        if action == "Update" && is_of_nothing && !has_audit_log {
            return Ok(false);
        }

        // Resolve project scope from caller tenant_id, else fall back to row's `projectId`
        // (so master-admin / root writes with a project in the row are still audited, #14481).
        let Some(project_id) = resolve_event_project_id(event, current_row.as_ref(), before) else {
            return Ok(false);
        };
        let Some(settings) = self
            .load_project_settings(project_id, now)
            .await
            .map_err(gov_err_str)?
        else {
            return Ok(false);
        };
        let changes = match given_changes {
            Some(changes) => changes,
            None => build_redacted_audit_changes(action, table, before, current_row.as_ref()),
        };
        // Skip empty no-op updates when a `before` snapshot was provided.
        if action == "Update" && before.is_some() && changes.is_empty() {
            return Ok(false);
        }
        let effective_settings =
            with_audit_switch_recorded(settings, action, &event.table_name, &changes);
        let is_system = event.actor_type.eq_ignore_ascii_case("System");
        if !self.is_eligible(&effective_settings, is_system, now).await {
            return Ok(false);
        }
        let (user_name, user_email) = match event
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            Some(uid) => self.lookup_user(uid).await,
            None => (None, None),
        };
        let metadata_row = current_row.as_ref().or(before);
        let (resource_type, resource_name, root_resource_type, root_resource_id) =
            resolve_audit_resource_metadata(
                table,
                &event.table_name,
                &event.record_id,
                metadata_row,
            );
        let changes_json = Value::Array(changes).to_string();
        let retention = now + ChronoDuration::days(effective_settings.retention_days);
        let ran_as = WorkflowRunAsColumns::of(event);
        let row = serde_json::json!({
            "_id": Uuid::now_v7().to_string(),
            "projectId": project_id.to_string(),
            "resourceType": resource_type,
            "resourceId": event.record_id,
            "resourceName": resource_name,
            "rootResourceType": root_resource_type,
            "rootResourceId": root_resource_id,
            "action": action,
            "userId": event.user_id,
            "userName": user_name,
            "userEmail": user_email,
            "userType": event.actor_type,
            "apiKeyId": (event.actor_type == "APIKey").then_some(event.actor_id.as_deref()).flatten(),
            "apiKeyName": event.api_key_name,
            "mcpOAuthGrantId": (event.actor_type == "MCPOAuth").then_some(event.actor_id.as_deref()).flatten(),
            "mcpClientName": event.mcp_client_name,
            "workflowId": (event.actor_type == "Workflow").then_some(event.actor_id.as_deref()).flatten(),
            "workflowName": event.workflow_name,
            "workflowRunAs": ran_as.run_as,
            "workflowRunAsCustomRoleName": ran_as.custom_role_name,
            "workflowRunAsGiverUserId": ran_as.giver_user_id,
            "workflowRunAsGiverApiKeyId": ran_as.giver_api_key_id,
            "workflowRunAsGiverName": ran_as.giver_name,
            "changes": changes_json,
            "retentionDate": format_ch_datetime(retention),
        });
        self.write_audit_rows(&[row]).await?;
        Ok(true)
    }

    /// The projects `user_id` is a member of (an accepted invitation) that record audit logs,
    /// each with the days it keeps an entry, whether or not it stores system events.
    async fn recording_projects_of(
        &self,
        user_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<(Uuid, i64)>, String> {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "TeamMember"
               WHERE "userId" = $1 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(gov_err_str)?;
        self.recording_among(project_ids, now).await
    }

    /// Of `project_ids`, the ones that record audit logs, each with the days it keeps an entry,
    /// whether or not it stores system events.
    async fn recording_among(
        &self,
        project_ids: Vec<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Vec<(Uuid, i64)>, String> {
        let mut recording = Vec::new();
        for project_id in project_ids {
            let settings = self
                .load_project_settings(project_id, now)
                .await
                .map_err(gov_err_str)?;
            if let Some(settings) = settings {
                if self.is_eligible(&settings, false, now).await {
                    recording.push((project_id, settings.retention_days));
                }
            }
        }
        Ok(recording)
    }

    /// Records people's saved sign-in settings cleared (`recordSignInSettingsCleared`, issue
    /// #9762) in every project each is a member of that records audit logs: an Update of the
    /// person, named by their name or their email, by whoever cleared it, whose fields are what
    /// was removed. How many entries it wrote.
    pub async fn record_people_s_sign_in_settings_cleared(
        &self,
        events: &[SignInSettingsClearedAudit],
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let mut actors: HashMap<Uuid, (Option<String>, Option<String>)> = HashMap::new();
        let mut rows = Vec::new();
        for event in events.iter().filter(|event| !event.changes.is_empty()) {
            let projects = self.recording_projects_of(event.user_id, now).await?;
            if projects.is_empty() {
                continue;
            }
            let (name, email) = self.lookup_user(event.user_id).await;
            let resource_name = name.filter(|name| !name.is_empty()).or(email);
            // Whoever cleared them, looked up once.
            let (actor_name, actor_email) = match actors.get(&event.cleared_by_user_id) {
                Some(actor) => actor.clone(),
                None => {
                    let actor = self.lookup_user(event.cleared_by_user_id).await;
                    actors.insert(event.cleared_by_user_id, actor.clone());
                    actor
                }
            };
            let changes = Value::Array(event.changes.clone()).to_string();
            for (project_id, retention_days) in projects {
                let retention = now + ChronoDuration::days(retention_days);
                rows.push(serde_json::json!({
                    "_id": Uuid::now_v7().to_string(),
                    "projectId": project_id.to_string(),
                    "resourceType": "User",
                    "resourceId": event.user_id.to_string(),
                    "resourceName": resource_name,
                    "rootResourceType": "User",
                    "rootResourceId": event.user_id.to_string(),
                    "action": "Update",
                    "userId": event.cleared_by_user_id.to_string(),
                    "userName": actor_name,
                    "userEmail": actor_email,
                    "userType": "User",
                    "changes": changes,
                    "retentionDate": format_ch_datetime(retention),
                }));
            }
        }
        let count = rows.len() as u64;
        self.write_audit_rows(&rows).await?;
        Ok(count)
    }

    /// Records failed sign-ins to existing accounts (`AuditLogRecorder.recordSignInFailures`,
    /// issue #6788), each filed as a sign-in is: in every project the account's person is a
    /// member of that records audit logs, whether or not it stores system events, and nowhere
    /// else. The entry is about the attempt - a Sign-In Attempt, by the attempt's id, which every
    /// project's entry about it shares - named by the device it came from, rolling up to the
    /// account; its actor is the account. How many entries it wrote.
    pub async fn record_people_s_sign_in_failures(
        &self,
        events: &[SignInFailureAuditEvent],
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let mut rows = Vec::new();
        for event in events {
            let projects = self.recording_projects_of(event.user_id, now).await?;
            // Read only once one of their projects records it.
            if projects.is_empty() {
                continue;
            }
            let (name, email) = self.lookup_user(event.user_id).await;
            let user_id = event.user_id.to_string();
            for (project_id, retention_days) in projects {
                let changes = Value::Array(build_sign_in_failure_changes(event, project_id));
                rows.push(serde_json::json!({
                    "_id": Uuid::now_v7().to_string(),
                    "projectId": project_id.to_string(),
                    "resourceType": "Sign-In Attempt",
                    "resourceId": event.attempt_id.to_string(),
                    "resourceName": event.device.as_deref().unwrap_or("Unknown device"),
                    "rootResourceType": "User",
                    "rootResourceId": user_id,
                    "action": "SignInFailed",
                    "userId": user_id,
                    "userName": name,
                    "userEmail": email,
                    "userType": "User",
                    "changes": changes.to_string(),
                    "retentionDate": format_ch_datetime(now + ChronoDuration::days(retention_days)),
                }));
            }
        }
        let count = rows.len() as u64;
        self.write_audit_rows(&rows).await?;
        Ok(count)
    }

    /// Records an event of a session (Node's `AuditLogRecorder.recordSessionEvents` and
    /// `recordStatusPageSessionEvents`): a person's in every project they are a member of that
    /// records audit logs, a status page reader's in the status page's project alone - whether or
    /// not the project stores system events, as a session is its person's, whoever ended it.
    /// Returns how many entries were written.
    pub async fn record_session_event(
        &self,
        event: &SessionAuditEvent,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let recording = match &event.owner {
            SessionOwner::User { user_id } => self.recording_projects_of(*user_id, now).await?,
            SessionOwner::StatusPageReader { project_id, .. } => {
                self.recording_among(vec![*project_id], now).await?
            }
        };
        // Read only once one of their projects records it.
        if recording.is_empty() {
            return Ok(0);
        }
        // What the entry is about, what it rolls up to, and who it is said of: a reader is no
        // OneUptime user, so theirs names no user, and its actor is their address.
        let (resource_type, root_type, root_id, user_id, name, email, user_type) =
            match &event.owner {
                SessionOwner::User { user_id } => {
                    let (name, email) = self.lookup_user(*user_id).await;
                    let id = user_id.to_string();
                    (
                        "User Session",
                        "User",
                        id.clone(),
                        Some(id),
                        name,
                        email,
                        "User",
                    )
                }
                SessionOwner::StatusPageReader {
                    status_page_id,
                    email,
                    ..
                } => (
                    "Status Page Private User Session",
                    "Status Page",
                    status_page_id.to_string(),
                    None,
                    None,
                    email.clone(),
                    "StatusPagePrivateUser",
                ),
            };
        let rows: Vec<Value> = recording
            .into_iter()
            .map(|(project_id, retention_days)| {
                let changes = Value::Array(build_session_audit_changes(event, project_id));
                serde_json::json!({
                    "_id": Uuid::now_v7().to_string(),
                    "projectId": project_id.to_string(),
                    "resourceType": resource_type,
                    "resourceId": event.session_id.to_string(),
                    "resourceName": event.device.as_deref().unwrap_or("Unknown device"),
                    "rootResourceType": root_type,
                    "rootResourceId": root_id,
                    "action": event.action.as_str(),
                    "userId": user_id,
                    "userName": name,
                    "userEmail": email,
                    "userType": user_type,
                    "changes": changes.to_string(),
                    "retentionDate": format_ch_datetime(now + ChronoDuration::days(retention_days)),
                })
            })
            .collect();
        self.write_audit_rows(&rows).await?;
        Ok(rows.len() as u64)
    }

    /// Executes `AuditLog:EndSessionsThatRanOut`: revokes expired / over-length / idle
    /// `"UserSession"` rows in PG within the 24-hour lookback window (applying idle timeout
    /// only to sessions with `additionalInfo.reportsActivityWhileInUse = true` + 30m margin,
    /// re-checking `lastActiveAt` in the UPDATE, and skipping audit logging if 0 rows matched,
    /// `#14489` Finding 10) and writes `SessionTimeout` rows with full `changes` details.
    pub async fn end_sessions_that_ran_out(
        &self,
        lengths: Option<SessionLengths>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let recording = self.is_billing_enabled.load(Ordering::Relaxed)
            || self
                .license
                .is_feature_active(EnterpriseFeature::AuditLogs, now)
                .await;
        if !recording {
            return Ok(0);
        }

        type ActiveSessionRow = (
            Uuid,
            DateTime<Utc>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<Value>,
        );
        let rows: Vec<ActiveSessionRow> = sqlx::query_as(
            r#"SELECT _id, "createdAt", "refreshTokenExpiresAt", "lastActiveAt", "additionalInfo"
                   FROM "UserSession"
                   WHERE "deletedAt" IS NULL AND "isRevoked" = false"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(gov_err_str)?;

        let mut ended_sessions = Vec::new();
        for (session_id, created_at, refresh_exp, last_active, additional_info) in rows {
            if let Some((revoked_reason, idle_cutoff)) = evaluate_session_timeout_outcome(
                created_at,
                refresh_exp,
                last_active,
                additional_info.as_ref(),
                lengths,
                now,
            ) {
                let ran_out_at = session_ran_out_at(
                    revoked_reason,
                    created_at,
                    last_active,
                    additional_info.as_ref(),
                    lengths,
                    now,
                );
                ended_sessions.push((session_id, revoked_reason, idle_cutoff, ran_out_at));
            }
        }
        if ended_sessions.is_empty() {
            return Ok(0);
        }

        let mut ended_count = 0u64;
        for (session_id, revoked_reason, idle_cutoff, ran_out_at) in ended_sessions {
            let res = sqlx::query(
                r#"UPDATE "UserSession"
                   SET "isRevoked" = true,
                       "revokedAt" = $2,
                       "revokedReason" = $3,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "isRevoked" = false
                     AND ($4::timestamptz IS NULL OR "lastActiveAt" <= $4)"#,
            )
            .bind(session_id)
            .bind(now)
            .bind(revoked_reason)
            .bind(idle_cutoff)
            .execute(&self.pool)
            .await
            .map_err(gov_err_str)?;
            if res.rows_affected() > 0 {
                ended_count += res.rows_affected();
                let ended =
                    session_events(&self.pool, SessionKind::User, &[session_id], None, true)
                        .await
                        .map_err(gov_err_str)?;
                for mut event in ended {
                    event.ended_at = event.ended_at.or(ran_out_at);
                    self.record_session_event(&event, now).await?;
                }
            }
        }
        Ok(ended_count)
    }
}

#[async_trait]
impl AuditEmitter for PgAuditLogRecorder {
    async fn emit_audit(&self, event: AuditEvent) {
        if let Err(err) = self.record_event(&event, Utc::now()).await {
            tracing::warn!(%err, table = %event.table_name, "AuditLog: failed to record audit event");
        }
    }

    async fn record_session_events(&self, events: Vec<SessionAuditEvent>) {
        for event in events {
            if let Err(err) = self.record_session_event(&event, Utc::now()).await {
                tracing::warn!(%err, "AuditLog: failed to record a session event");
            }
        }
    }

    async fn record_sign_in_settings_cleared(&self, events: &[SignInSettingsClearedAudit]) {
        let recorded = self.record_people_s_sign_in_settings_cleared(events, Utc::now());
        if let Err(err) = recorded.await {
            tracing::warn!(%err, "AuditLog: failed to record cleared sign-in settings");
        }
    }

    async fn record_sign_in_failures(&self, events: Vec<SignInFailureAuditEvent>) {
        let recorded = self.record_people_s_sign_in_failures(&events, Utc::now());
        if let Err(err) = recorded.await {
            tracing::warn!(%err, "AuditLog: failed to record failed sign-ins");
        }
    }

    async fn record_update(&self, update: AuditUpdate) {
        if let Err(err) = self.record_update_event(&update, Utc::now()).await {
            tracing::warn!(%err, table = %update.event.table_name, "AuditLog: failed to record update event");
        }
    }

    async fn record_delete(&self, event: AuditEvent, before: Map<String, Value>) {
        let recorded = self.record_event_with_before(&event, Some(&before), Utc::now());
        if let Err(err) = recorded.await {
            tracing::warn!(%err, table = %event.table_name, "AuditLog: failed to record delete event");
        }
    }
}

fn resolve_event_project_id(
    event: &AuditEvent,
    current_row: Option<&Map<String, Value>>,
    before: Option<&Map<String, Value>>,
) -> Option<Uuid> {
    if let Some(id) = event
        .tenant_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
    {
        return Some(id);
    }
    if event.table_name == PROJECT_TABLE {
        return Uuid::parse_str(&event.record_id).ok();
    }
    for map in [current_row, before].into_iter().flatten() {
        if let Some(id) = map
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            return Some(id);
        }
    }
    None
}

/// The settings an entry is held to. The change that switches a project's audit logs on or off
/// is recorded as if they were on (`AuditLogRecorder.withAuditSwitchRecorded`): switched off,
/// they are off by now, and switched on, this server may still remember them off. Its plan or
/// license, and whether it stores what OneUptime does itself, are asked of it all the same.
fn with_audit_switch_recorded(
    mut settings: CachedAuditProjectSettings,
    action: &str,
    table_name: &str,
    changes: &[Value],
) -> CachedAuditProjectSettings {
    if action == "Update"
        && table_name == PROJECT_TABLE
        && changes
            .iter()
            .any(|change| change.get("field").and_then(Value::as_str) == Some("enableAuditLogs"))
    {
        settings.enable_audit_logs = true;
    }
    settings
}

/// When a session the server's lengths ended ran out (`UserSessionService.getRanOutAt`): its
/// sign-in plus its session length, or its last activity plus its idle timeout, never later than
/// `now`. `None` for one whose refresh token ran out, which its row says itself.
fn session_ran_out_at(
    revoked_reason: &str,
    created_at: DateTime<Utc>,
    last_active: Option<DateTime<Utc>>,
    additional_info: Option<&Value>,
    lengths: Option<SessionLengths>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let is_sso = additional_info.and_then(|v| v.get("isGlobalLogin")) == Some(&Value::Bool(false));
    let rule = lengths.map(|l| if is_sso { l.sso } else { l.standard })?;
    let (from, minutes) = if revoked_reason == SessionEndReason::LengthReached.revoked_reason() {
        (created_at, rule.length_in_minutes?)
    } else if revoked_reason == SessionEndReason::Inactive.revoked_reason() {
        (last_active?, rule.idle_timeout_in_minutes?)
    } else {
        return None;
    };
    Some((from + ChronoDuration::minutes(minutes)).min(now))
}

/// Evaluates whether a live `UserSession` ran out within the 24-hour lookback window,
/// returning `(revoked_reason, optional_idle_sweep_cutoff)` (`#14489` Finding 10).
fn evaluate_session_timeout_outcome(
    created_at: DateTime<Utc>,
    refresh_exp: DateTime<Utc>,
    last_active: Option<DateTime<Utc>>,
    additional_info: Option<&Value>,
    lengths: Option<SessionLengths>,
    now: DateTime<Utc>,
) -> Option<(&'static str, Option<DateTime<Utc>>)> {
    let lookback = ChronoDuration::hours(SESSIONS_RAN_OUT_LOOKBACK_HOURS);
    if refresh_exp <= now {
        return (refresh_exp > now - lookback).then_some((SESSION_EXPIRED_REVOKED_REASON, None));
    }
    let is_sso = additional_info.and_then(|v| v.get("isGlobalLogin")) == Some(&Value::Bool(false));
    let rule = lengths.map(|l| if is_sso { l.sso } else { l.standard })?;
    if let Some(length_mins) = rule.length_in_minutes {
        let len_dur = ChronoDuration::minutes(length_mins);
        if created_at + len_dur <= now {
            return (created_at > now - len_dur - lookback)
                .then_some((SessionEndReason::LengthReached.revoked_reason(), None));
        }
    }
    let reports_activity = additional_info
        .and_then(|v| v.get("reportsActivityWhileInUse"))
        .is_some_and(|v| v == &Value::Bool(true) || v.as_str() == Some("true"));
    if reports_activity {
        if let (Some(idle_mins), Some(active_at)) = (rule.idle_timeout_in_minutes, last_active) {
            let idle_dur = ChronoDuration::minutes(idle_mins);
            let sweep_cutoff =
                now - idle_dur - ChronoDuration::minutes(IDLE_TIMEOUT_SWEEP_MARGIN_MINUTES);
            let lookback_cutoff = now - idle_dur - lookback;
            if active_at <= sweep_cutoff && active_at > lookback_cutoff {
                return Some((
                    SessionEndReason::Inactive.revoked_reason(),
                    Some(sweep_cutoff),
                ));
            }
        }
    }
    None
}

/// Evaluates whether a live `UserSession` ran out within the 24-hour lookback window,
/// matching Node's `UserSessionService.endSessionsThatRanOut` (`#14481` Finding 7, `#14489` #10).
pub fn evaluate_session_timeout_reason(
    created_at: DateTime<Utc>,
    refresh_exp: DateTime<Utc>,
    last_active: Option<DateTime<Utc>>,
    additional_info: Option<&Value>,
    lengths: Option<SessionLengths>,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    evaluate_session_timeout_outcome(
        created_at,
        refresh_exp,
        last_active,
        additional_info,
        lengths,
        now,
    )
    .map(|(reason, _)| reason)
}

fn normalize_audit_action(op: &str) -> &'static str {
    match op.to_ascii_lowercase().as_str() {
        "create" => "Create",
        "update" => "Update",
        "delete" => "Delete",
        _ => "Download",
    }
}

fn format_ch_datetime(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Verifies the internal `CLUSTER_KEY_HEADER` on `/notification/custom-channel/send`.
pub(super) fn verify_internal_cluster_key(secret: &str, headers: &HeaderMap) -> bool {
    let Ok(expected) = encode_cluster_key_header_value(secret) else {
        return false;
    };
    let presented = headers
        .get(CLUSTER_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    bool::from(
        Sha256::digest(presented.as_bytes())
            .as_slice()
            .ct_eq(Sha256::digest(expected.as_bytes()).as_slice()),
    )
}

#[cfg(test)]
mod governance_unit_tests {
    use super::*;
    use ou_auth::session_length::SessionLengthRule;
    use ou_db_pg::WorkflowRunAsAudit;
    use serde_json::json;

    #[test]
    fn session_timeout_evaluation_enforces_24h_lookback_and_reports_activity_flag() {
        let now = Utc::now();
        let lengths = Some(SessionLengths {
            standard: SessionLengthRule {
                length_in_minutes: Some(60),
                idle_timeout_in_minutes: Some(15),
            },
            sso: SessionLengthRule {
                length_in_minutes: Some(120),
                idle_timeout_in_minutes: Some(30),
            },
        });

        // Expired refresh token within 24h -> revoked; older than 24h -> skipped (no upgrade flood!).
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::hours(2),
                now - ChronoDuration::minutes(5),
                None,
                None,
                lengths,
                now,
            ),
            Some(SESSION_EXPIRED_REVOKED_REASON)
        );
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::days(10),
                now - ChronoDuration::hours(25),
                None,
                None,
                lengths,
                now,
            ),
            None
        );

        // Max session length reached within 24h -> revoked; older than length + 24h -> skipped.
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::minutes(90),
                now + ChronoDuration::hours(2),
                None,
                None,
                lengths,
                now,
            ),
            Some(SessionEndReason::LengthReached.revoked_reason())
        );
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::hours(30),
                now + ChronoDuration::hours(2),
                None,
                None,
                lengths,
                now,
            ),
            None
        );

        // Idle timeout WITHOUT reportsActivityWhileInUse (e.g. mobile app) -> NOT revoked!
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::minutes(40),
                now + ChronoDuration::hours(2),
                Some(now - ChronoDuration::minutes(25)),
                None,
                lengths,
                now,
            ),
            None
        );

        // Idle timeout WITH reportsActivityWhileInUse = true, within 30m sweep margin -> NOT yet revoked!
        let browser_info = json!({ "reportsActivityWhileInUse": true });
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::minutes(40),
                now + ChronoDuration::hours(2),
                Some(now - ChronoDuration::minutes(25)),
                Some(&browser_info),
                lengths,
                now,
            ),
            None
        );

        // Idle timeout WITH reportsActivityWhileInUse = true and past idle + 30m -> revoked!
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::minutes(55),
                now + ChronoDuration::hours(2),
                Some(now - ChronoDuration::minutes(50)),
                Some(&browser_info),
                lengths,
                now,
            ),
            Some(SessionEndReason::Inactive.revoked_reason())
        );

        // SSO session uses SSO rule (`isGlobalLogin: false`).
        let sso_info = json!({ "isGlobalLogin": false, "reportsActivityWhileInUse": "true" });
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::minutes(90),
                now + ChronoDuration::hours(2),
                Some(now - ChronoDuration::minutes(5)),
                Some(&sso_info),
                lengths,
                now,
            ),
            None
        );
        // No max length configured and missing last_active with reportsActivityWhileInUse=true.
        let no_len_rules = Some(SessionLengths {
            standard: SessionLengthRule {
                length_in_minutes: None,
                idle_timeout_in_minutes: Some(30),
            },
            sso: SessionLengthRule {
                length_in_minutes: None,
                idle_timeout_in_minutes: Some(30),
            },
        });
        assert_eq!(
            evaluate_session_timeout_reason(
                now - ChronoDuration::hours(2),
                now + ChronoDuration::days(1),
                None,
                Some(&json!({"reportsActivityWhileInUse": true})),
                no_len_rules,
                now,
            ),
            None
        );
    }

    #[test]
    fn event_project_resolution_and_disable_check() {
        let pid = Uuid::new_v4();
        let ev_no_tenant = AuditEvent {
            table_name: "Monitor".to_string(),
            operation: "update".to_string(),
            record_id: Uuid::new_v4().to_string(),
            tenant_id: None,
            user_id: None,
            actor_type: "MasterAdmin".to_string(),
            actor_id: None,
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: None,
        };
        let row_map: Map<String, Value> =
            serde_json::from_value(json!({"projectId": pid.to_string()})).unwrap_or_default();
        assert_eq!(
            resolve_event_project_id(&ev_no_tenant, Some(&row_map), None),
            Some(pid)
        );
        let ev_with_tenant = AuditEvent {
            tenant_id: Some(pid.to_string()),
            ..ev_no_tenant.clone()
        };
        assert_eq!(
            resolve_event_project_id(&ev_with_tenant, None, None),
            Some(pid)
        );
        assert_eq!(
            resolve_event_project_id(&ev_no_tenant, Some(&Map::new()), None),
            None
        );
        let proj_ev = AuditEvent {
            table_name: "Project".to_string(),
            record_id: pid.to_string(),
            ..ev_no_tenant.clone()
        };
        assert_eq!(resolve_event_project_id(&proj_ev, None, None), Some(pid));
        assert_eq!(resolve_event_project_id(&ev_no_tenant, None, None), None);

        let off_settings = CachedAuditProjectSettings {
            enable_audit_logs: false,
            retention_days: 30,
            store_system_events: false,
            plan_name: Some("Enterprise".to_string()),
            cached_at: Utc::now(),
        };
        let toggle_change = vec![json!({
            "field": "enableAuditLogs",
            "oldValue": false,
            "newValue": true,
        })];
        assert!(
            with_audit_switch_recorded(off_settings.clone(), "Update", "Project", &toggle_change)
                .enable_audit_logs
        );
        assert!(
            !with_audit_switch_recorded(off_settings.clone(), "Update", "Monitor", &toggle_change)
                .enable_audit_logs
        );
        assert!(
            !with_audit_switch_recorded(off_settings, "Create", "Project", &toggle_change)
                .enable_audit_logs
        );

        assert!(parse_ch_datetime("2026-05-01T10:00:00Z").is_some());
        assert!(parse_ch_datetime("2026-05-01 10:00:00.123").is_some());
        assert!(parse_ch_datetime("2026-05-01 10:00:00").is_some());
        assert!(parse_ch_datetime("not-a-date").is_none());

        assert_eq!(
            parse_project_uuid(&Uuid::nil().to_string()).ok(),
            Some(Uuid::nil())
        );
        assert!(parse_project_uuid("not-a-uuid").is_err());

        let mut tl_valid = Map::new();
        tl_valid.insert("monitorId".to_string(), json!("mon-42"));
        let (_, _, rt_valid, rid_valid) = resolve_audit_resource_metadata(
            find_table("MonitorStatusTimeline"),
            "MonitorStatusTimeline",
            "tl-1",
            Some(&tl_valid),
        );
        assert_eq!(rt_valid, "Monitor");
        assert_eq!(rid_valid, "mon-42");

        let mut tl_empty = Map::new();
        tl_empty.insert("monitorId".to_string(), json!(""));
        let (_, _, _, rid_empty) = resolve_audit_resource_metadata(
            find_table("MonitorStatusTimeline"),
            "MonitorStatusTimeline",
            "tl-2",
            Some(&tl_empty),
        );
        assert_eq!(rid_empty, "tl-2");
    }

    /// `getWorkflowRunAsAuditColumns`: what an entry says a workflow ran as, and with whose
    /// permissions, is only what goes together (#16865).
    #[test]
    fn an_entry_says_what_its_workflow_ran_as_and_who_gave_it() {
        let said = |value: &str| Some(value.to_string());
        // Everything named, as no run names it: which of it is kept is what is asked.
        let ran_as = |run_as: &str| AuditEvent {
            table_name: "Monitor".to_string(),
            operation: "update".to_string(),
            record_id: Uuid::nil().to_string(),
            tenant_id: None,
            user_id: None,
            actor_type: "Workflow".to_string(),
            actor_id: said("workflow-1"),
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: Some(WorkflowRunAsAudit {
                run_as: run_as.to_string(),
                custom_role_name: said(" Deployer "),
                given_by_user_id: said("user-1"),
                given_by_api_key_id: said("key-1"),
                given_by_name: said(" Alice "),
            }),
        };
        let given = WorkflowRunAsColumns {
            run_as: Some("ProjectOwner"),
            giver_api_key_id: Some("key-1"),
            giver_name: Some("Alice"),
            ..WorkflowRunAsColumns::default()
        };
        assert_eq!(WorkflowRunAsColumns::of(&ran_as("ProjectOwner")), given);
        assert_eq!(
            WorkflowRunAsColumns::of(&ran_as("CustomRole")),
            WorkflowRunAsColumns {
                run_as: Some("CustomRole"),
                custom_role_name: Some("Deployer"),
                ..given
            }
        );
        // The default permissions are nobody's to give, and a workflow with no Run As has them.
        for default in ["Default", ""] {
            assert_eq!(
                WorkflowRunAsColumns::of(&ran_as(default)),
                WorkflowRunAsColumns {
                    run_as: Some("Default"),
                    ..WorkflowRunAsColumns::default()
                }
            );
        }

        let mut by_a_person = ran_as("ProjectOwner");
        by_a_person.workflow_run_as_audit = Some(WorkflowRunAsAudit {
            run_as: "ProjectOwner".to_string(),
            custom_role_name: None,
            given_by_user_id: said("user-1"),
            given_by_api_key_id: said(""),
            given_by_name: said("  "),
        });
        assert_eq!(
            WorkflowRunAsColumns::of(&by_a_person),
            WorkflowRunAsColumns {
                run_as: Some("ProjectOwner"),
                giver_user_id: Some("user-1"),
                ..WorkflowRunAsColumns::default()
            }
        );

        // No such Run As, no word of it, and no workflow.
        let nothing = WorkflowRunAsColumns::default();
        assert_eq!(WorkflowRunAsColumns::of(&ran_as("Root")), nothing);
        by_a_person.workflow_run_as_audit = None;
        assert_eq!(WorkflowRunAsColumns::of(&by_a_person), nothing);
        let not_a_workflows = AuditEvent {
            actor_type: "User".to_string(),
            ..ran_as("ProjectOwner")
        };
        assert_eq!(WorkflowRunAsColumns::of(&not_a_workflows), nothing);
    }

    #[test]
    fn explicit_include_columns_records_unreadable_secret_rotation_redacted() {
        for (table_name, col_name) in [("Workflow", "webhookSigningSecret"), ("ApiKey", "apiKey")] {
            let table = find_table(table_name);
            let mut before = Map::new();
            before.insert(col_name.to_string(), json!("old-secret-value"));
            let mut after = Map::new();
            after.insert(col_name.to_string(), json!("new-secret-value"));

            // Default audit diff skips unreadable columns (empty read permissions).
            let default_changes =
                build_redacted_audit_changes("Update", table, Some(&before), Some(&after));
            assert!(
                default_changes.is_empty(),
                "{table_name}.{col_name}: {default_changes:?}"
            );

            // Explicit include_columns includes the unreadable column, still redacted.
            let included = build_redacted_audit_changes_including(
                "Update",
                table,
                Some(&before),
                Some(&after),
                &[col_name],
            );
            assert_eq!(
                included,
                vec![json!({
                    "field": col_name,
                    "oldValue": "[REDACTED]",
                    "newValue": "[REDACTED]",
                })],
                "{table_name}.{col_name}"
            );
        }
    }
}
