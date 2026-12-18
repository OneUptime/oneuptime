//! PostgreSQL & ClickHouse-backed Enterprise Governance stores, `PgAuditLogRecorder`,
//! `PostgresBackupTools` (`pg_dump`/`pg_restore`), live AdminHealth console, and per-area
//! HTTP routers.
//!
//! Reads and writes Node's exact tables: `GlobalConfig`, `Project`, `User`, `UserSession`,
//! `Team`, `TeamMember`, `TeamComplianceSetting`, `AuditLogExport`, `BackupSetting`,
//! `BackupRun`, `CustomNotificationChannel`, `UserNotificationRule`, and ClickHouse
//! `AuditLogV2`.

use crate::admin_health_clickhouse::DEFAULT_CLICKHOUSE_CLUSTER_NAME;
use crate::audit_export::{
    build_session_audit_changes, build_test_export_record, decrypt_json_secrets,
    deliver_audit_export_batch, deliver_audit_export_batch_with_retries, export_backoff_minutes,
    format_export_record, infer_root_resource_column, is_audit_reported_column,
    is_audit_secret_column, is_audit_table_exempt, is_operation_excluded_from_audit,
    limit_audit_value, looks_like_secret_name, merge_secret_overrides,
    resource_name_columns_for_table, AUDIT_NAME_LIKE_COLUMNS,
};
use crate::backup_engine::{
    build_backup_manifest, build_backup_storage_backend, build_clickhouse_backup_sql,
    build_clickhouse_engine_clause, build_clickhouse_restore_sql, compute_file_sha256,
    compute_next_backup_at, compute_next_drill_at, format_backup_name, is_backup_name,
    run_pg_restore_to_dbname, select_expired_backup_names, stream_pg_dump_to_file,
    verify_pg_dump_toc, BackupStorageBackend, BACKUP_CLICKHOUSE_FOLDER_NAME,
    BACKUP_MANIFEST_FILE_NAME, BACKUP_POSTGRES_FILE_NAME, BACKUP_RETRY_DELAY_SECS,
    BACKUP_STALE_RUN_SECS, BACKUP_STATUS_CANCELLED, BACKUP_STATUS_FAILED, BACKUP_STATUS_QUEUED,
    BACKUP_STATUS_RUNNING, BACKUP_STATUS_SUCCEEDED,
};
use crate::caller::{thrown, with_callers, Caller, EeAuth, NOT_YOUR_PROJECTS_DATA};
use crate::governance::{
    license_required_response, refused_value, stealth_not_found, validate_branding_image_data_url,
    BrandingSettings, AUDIT_LOG_EXPORT_SETTLE_SECS, AUDIT_LOG_FAILING_ALERT_MINS,
    AUDIT_LOG_OBJECT_FLUSH_AGE_SECS, AUDIT_LOG_RETENTION_ALERT_HOURS, BRANDING_IMAGE_CSP,
    HELP_LINKS_NEED_A_PERSON,
};
use crate::help_and_support::{
    apply_help_item_change, apply_white_label_update, build_help_and_support_answer,
    image_extension, read_help_and_support_seed, read_help_and_support_settings,
    read_help_item_change, to_help_and_support_json, to_seeded_help_and_support_json,
    to_white_label_settings_response, BrandingImageKind, HelpAndSupportAnswerJson,
    HELP_AND_SUPPORT_LINKS_ITEMS,
};
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::pg_billing::BillingMailer;
use crate::session_length::parse_session_length_preview;
use crate::team_compliance::{evaluate_team_compliance_pg, TeamComplianceStatusJson};
use crate::{admin_health, admin_health_clickhouse, admin_query_console};
use async_trait::async_trait;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::StreamExt;
use ou_auth::session_audit::{session_events, SessionKind};
use ou_auth::session_length::{SessionEndReason, SessionLengthRule, SessionLengths};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::{DatastoreConfig, EnvSource, PostgresSettings};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::session_audit::{SessionAuditEvent, SessionOwner};
use ou_db_pg::{
    find_table, project_people, AuditEmitter, AuditEvent, DbError, HookContext, HookRegistryError,
    ModelHooks, OnDelete, OnUpdate, PgHookRegistry, PgService, PgServiceConfig,
    SignInSettingsClearedAudit, SqlxPgExecutor,
};
use ou_http_kit::{
    encode_cluster_key_header_value, send_pinned_request_direct, RetryConfig, SsrfPolicy,
    CLUSTER_KEY_HEADER,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use ou_workers::consumers::audit_log_write::AUDIT_LOG_WRITE_JOB_NAME;
use ou_workers::executors::instance_capacity::load_master_admins;
use ou_workers::queues::QueueName;
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;

fn gov_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// ClickHouse distributed table storing immutable audit log entries.
pub const AUDIT_LOG_CH_TABLE: &str = "AuditLogV2";

/// Minimum audit log retention in days (`AuditLogRetention.ts`).
pub const MIN_AUDIT_RETENTION_DAYS: i64 = 7;

/// Maximum audit log retention in days (`AuditLogRetention.ts`).
pub const MAX_AUDIT_RETENTION_DAYS: i64 = 180;

/// Environment variable naming a custom PostgreSQL client tools directory.
pub const BACKUP_POSTGRES_BIN_DIR_ENV: &str = "BACKUP_POSTGRES_BIN_DIR";

/// Environment variable naming the root directory for local Enterprise backup artifacts.
pub const BACKUP_STORAGE_DIR_ENV: &str = "BACKUP_LOCAL_STORAGE_DIR";

/// Confirmation word required by `POST /backup/restore`.
pub const RESTORE_CONFIRMATION_WORD: &str = "restore";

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

/// Columns never recorded in audit log `changes` (`AUDIT_LOG_UNRECORDED_COLUMNS` + bookkeeping).
const AUDIT_SKIPPED_COLUMNS: &[&str] = &[
    "_id",
    "id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "slug",
    "projectId",
    "createdByUserId",
    "deletedByUserId",
];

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

fn redact_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let shaped = if looks_like_secret_name(k) {
                    if v.is_null() {
                        Value::Null
                    } else {
                        Value::String(AUDIT_LOG_REDACTED_VALUE.to_string())
                    }
                } else {
                    redact_json_value(v)
                };
                out.insert(k.clone(), shaped);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_json_value).collect()),
        other => other.clone(),
    }
}

fn shape_audit_column_value(
    table_name: &str,
    col_name: &str,
    col: Option<&PgColumnDescriptor>,
    value: &Value,
) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if is_audit_secret_column(table_name, col_name, col) {
        return Value::String(AUDIT_LOG_REDACTED_VALUE.to_string());
    }
    limit_audit_value(redact_json_value(value))
}

/// Resolves `(resource_type, resource_name, root_resource_type, root_resource_id)` from
/// schema metadata and a PostgreSQL row snapshot using Node's exact `AUDIT_LOG_ROOT_RESOURCE_TABLES`
/// and `inferRootResource` rules (`#14481` Finding 3).
pub fn resolve_audit_resource_metadata(
    table: Option<&PgTableDescriptor>,
    table_name: &str,
    record_id: &str,
    row: Option<&Map<String, Value>>,
) -> (String, Option<String>, String, String) {
    let resource_type = table
        .map(|t| t.singular_name.to_string())
        .unwrap_or_else(|| table_name.to_string());

    let resource_name = row.and_then(|map| {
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
        None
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
/// skipping volatile/unreadable/reported/worker-timestamp columns and limiting large JSON values.
pub fn build_redacted_audit_changes(
    action: &str,
    table: Option<&PgTableDescriptor>,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> Vec<Value> {
    let table_name = table.map(|t| t.table_name).unwrap_or_default();
    let root_fk = table.and_then(infer_root_resource_column).map(|(_, fk)| fk);
    let mut changes = Vec::new();
    let include_col = |name: &str| -> (bool, Option<&PgColumnDescriptor>) {
        if AUDIT_SKIPPED_COLUMNS.contains(&name) {
            return (false, None);
        }
        let col = table.and_then(|t| t.find_column(name));
        if col.is_some_and(|c| c.volatile || is_unreadable_column(c)) {
            return (false, col);
        }
        if root_fk != Some(name) && is_audit_reported_column(table_name, name) {
            return (false, col);
        }
        (true, col)
    };

    if action == "Update" {
        if let (Some(old_map), Some(new_map)) = (before, after) {
            let mut keys: BTreeSet<&str> = old_map.keys().map(String::as_str).collect();
            keys.extend(new_map.keys().map(String::as_str));
            for key in keys {
                let (keep, col) = include_col(key);
                if !keep {
                    continue;
                }
                let old_raw = old_map.get(key).unwrap_or(&Value::Null);
                let new_raw = new_map.get(key).unwrap_or(&Value::Null);
                if old_raw != new_raw {
                    changes.push(serde_json::json!({
                        "field": key,
                        "oldValue": shape_audit_column_value(table_name, key, col, old_raw),
                        "newValue": shape_audit_column_value(table_name, key, col, new_raw),
                    }));
                }
            }
            return changes;
        }
    }

    let (snapshot, value_key) = if action == "Delete" {
        (before.or(after), "oldValue")
    } else {
        (after.or(before), "newValue")
    };
    if let Some(map) = snapshot {
        let keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
        for key in keys {
            let (keep, col) = include_col(key);
            if !keep {
                continue;
            }
            let raw = &map[key];
            if raw.is_null() {
                continue;
            }
            changes.push(serde_json::json!({
                "field": key,
                value_key: shape_audit_column_value(table_name, key, col, raw),
            }));
        }
    }
    changes
}

/// Resolves and creates the local backup storage directory safely, rejecting path traversal
/// and symlinks that escape the configured backup root.
pub fn resolve_backup_storage_dir(
    configured_path: Option<&str>,
    env: &EnvSource,
) -> Result<PathBuf, String> {
    let env_root = env.get_non_empty(BACKUP_STORAGE_DIR_ENV);
    let default_root = env_root
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("oneuptime-backups"));
    std::fs::create_dir_all(&default_root).map_err(gov_err_str)?;
    let canonical_default_root = std::fs::canonicalize(&default_root).map_err(gov_err_str)?;
    let target = match configured_path.map(str::trim).filter(|p| !p.is_empty()) {
        None => default_root.clone(),
        Some(raw) => {
            if raw.contains('\0') {
                return Err("Backup destination path must not contain NUL bytes".to_string());
            }
            let path = Path::new(raw);
            if path.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err("Backup destination path must not contain '..'".to_string());
            }
            if path.is_absolute() {
                if !path.starts_with(&default_root) && !path.starts_with(&canonical_default_root) {
                    return Err(
                        "Backup destination path must stay within the configured backup root"
                            .to_string(),
                    );
                }
                path.to_path_buf()
            } else {
                default_root.join(path)
            }
        }
    };
    let check_within_root = |p: &Path| -> Result<PathBuf, String> {
        let canonical = std::fs::canonicalize(p).map_err(gov_err_str)?;
        if !canonical.starts_with(&canonical_default_root) {
            return Err(
                "Backup destination path must stay within the configured backup root".to_string(),
            );
        }
        Ok(canonical)
    };
    for existing in target.ancestors().filter(|p| p.exists()).take(1) {
        check_within_root(existing)?;
    }
    std::fs::create_dir_all(&target).map_err(gov_err_str)?;
    check_within_root(&target)
}

/// Builds the deterministic, traversal-free artifact file path for a backup run UUID.
pub fn resolve_safe_backup_artifact_path(base_dir: &Path, run_id: Uuid) -> PathBuf {
    base_dir.join(format!("backup-{run_id}.dump"))
}

/// Validates that an existing backup artifact path contains no traversal, resolves inside
/// `base_dir` after canonicalization, and points to a regular file.
pub fn verify_safe_artifact_path(location: &str, base_dir: &Path) -> Result<PathBuf, String> {
    let trimmed = location.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Backup artifact location is missing or invalid".to_string());
    }
    let path = Path::new(trimmed);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Backup artifact path must not contain '..'".to_string());
    }
    let canonical_base = std::fs::canonicalize(base_dir).map_err(gov_err_str)?;
    let canonical_artifact = std::fs::canonicalize(path).map_err(gov_err_str)?;
    if !canonical_artifact.starts_with(&canonical_base) {
        return Err("Backup artifact path escapes the configured backup directory".to_string());
    }
    if !canonical_artifact.is_file() {
        return Err("Backup artifact path is not a regular file".to_string());
    }
    Ok(canonical_artifact)
}

async fn deliver_custom_channel_webhook(
    policy: &SsrfPolicy,
    raw_url: &str,
    body: &serde_json::Value,
) -> (bool, Option<u16>, String) {
    let parsed = match Url::parse(raw_url) {
        Ok(u) => u,
        Err(e) => return (false, None, format!("Invalid webhook URL: {e}")),
    };
    let host = parsed.host_str().unwrap_or_default();
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let port = parsed.port_or_known_default().unwrap_or(80);
    let resolved_ips = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else if !matches!(parsed.scheme(), "http" | "https") {
        Vec::new()
    } else {
        match tokio::net::lookup_host((bare_host, port)).await {
            Ok(addrs) => addrs.map(|a| a.ip()).collect(),
            Err(e) => return (false, None, format!("DNS lookup failed: {e}")),
        }
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(10),
        ..RetryConfig::default()
    };
    match send_pinned_request_direct(
        policy,
        &retry,
        Method::POST,
        raw_url,
        resolved_ips,
        headers,
        Some(Bytes::from(body.to_string())),
    )
    .await
    {
        Ok(resp) => {
            let code = resp.status.as_u16();
            let success = resp.status.is_success();
            (success, Some(code), format!("HTTP {code}"))
        }
        Err(e) => (false, None, e.to_string()),
    }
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

/// PostgreSQL major versions probed in `/usr/libexec/postgresql<N>` and
/// `/usr/lib/postgresql/<N>/bin` (`PostgresTools.ts`).
const SEARCHED_PG_MAJORS: &[u32] = &[12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22];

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

/// ClickHouse/PostgreSQL-backed Enterprise audit log recorder (`ee/Server/AuditLog/AuditLogRecorder.ts`).
///
/// Implements [`ou_db_pg::AuditEmitter`] so every `PgService` write on `@EnableAuditLog`
/// tables records redacted, retention-stamped rows into ClickHouse `AuditLogV2`.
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

    async fn write_audit_rows(&self, rows: &[Value]) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut ndjson = String::new();
        for row in rows {
            ndjson.push_str(&row.to_string());
            ndjson.push('\n');
        }
        match self
            .clickhouse
            .insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, ndjson.as_bytes())
            .await
        {
            Ok(()) => Ok(()),
            Err(ch_err) => {
                // ClickHouse hiccuped: enqueue into the durable `AuditLogWrite` queue
                // so entries are retried instead of lost (`#14481` Finding 5).
                let queue = PgJobQueue::new(self.pool.clone());
                let job = EnqueueJob::new(
                    QueueName::AuditLogWrite.as_str(),
                    serde_json::json!({
                        "jobName": AUDIT_LOG_WRITE_JOB_NAME,
                        "data": { "rows": rows },
                    }),
                );
                queue.enqueue(&job).await.map_err(|q_err| {
                    format!("ClickHouse insert failed ({ch_err}) and AuditLogWrite queue fallback failed ({q_err})")
                })?;
                Ok(())
            }
        }
    }

    /// Evaluates eligibility and inserts one ClickHouse `AuditLogV2` row for `event`,
    /// enriching `resourceType` (singular display name), `resourceName`, `rootResourceType`,
    /// `rootResourceId`, and redacted `changes` from the schema descriptor and PG row.
    pub async fn record_event(
        &self,
        event: &AuditEvent,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.record_event_with_before(event, None, now).await
    }

    /// Evaluates eligibility and inserts one ClickHouse `AuditLogV2` row for `event` using
    /// an optional `before` row snapshot to compute exact per-column `oldValue`/`newValue` diffs.
    pub async fn record_event_with_before(
        &self,
        event: &AuditEvent,
        before: Option<&Map<String, Value>>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        if is_audit_table_exempt(&event.table_name) {
            return Ok(false);
        }
        let action = normalize_audit_action(&event.operation);
        if is_operation_excluded_from_audit(&event.table_name, action) {
            return Ok(false);
        }

        let table = find_table(&event.table_name);
        let current_row = match (table, Uuid::parse_str(&event.record_id).ok()) {
            (Some(t), Some(rid)) => self.fetch_row_snapshot(t, rid).await,
            _ => None,
        };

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
        let is_system = event.actor_type.eq_ignore_ascii_case("System");
        // Switching audit logging OFF on `Project` is always recorded even after the setting flips.
        let disabling_audit_logs =
            is_disabling_project_audit_logs(&event.table_name, before, current_row.as_ref());
        if !disabling_audit_logs && !self.is_eligible(&settings, is_system, now).await {
            return Ok(false);
        }
        let changes = build_redacted_audit_changes(action, table, before, current_row.as_ref());
        // Skip empty no-op updates when a `before` snapshot was provided.
        if action == "Update" && before.is_some() && changes.is_empty() {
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
        let retention = now + ChronoDuration::days(settings.retention_days);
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
            "changes": changes_json,
            "createdAt": format_ch_datetime(now),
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
                    "createdAt": format_ch_datetime(now),
                    "retentionDate": format_ch_datetime(retention),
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
                    "createdAt": format_ch_datetime(now),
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

fn is_disabling_project_audit_logs(
    table_name: &str,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> bool {
    table_name == PROJECT_TABLE
        && before.and_then(|m| m.get("enableAuditLogs")) == Some(&Value::Bool(true))
        && after.and_then(|m| m.get("enableAuditLogs")) == Some(&Value::Bool(false))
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

// ============================================================================
// Enterprise Backup Tools (pg_dump / pg_restore discovery & execution)
// ============================================================================

/// Discovered `pg_dump` / `pg_restore` binary pair for one PostgreSQL major version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresToolSet {
    /// Directory containing both binaries.
    pub directory: PathBuf,
    /// Parsed PostgreSQL major version (e.g. `16`).
    pub major: u32,
    /// Full version string printed by `--version` (e.g. `"16.4"`).
    pub version: String,
    /// Path to `pg_dump`.
    pub pg_dump: PathBuf,
    /// Path to `pg_restore`.
    pub pg_restore: PathBuf,
}

/// Parses `"pg_dump (PostgreSQL) 16.4 (...)"` into `(16, "16.4")`.
pub fn parse_postgres_tool_version(output: &str) -> Option<(u32, String)> {
    let (_, after) = output.split_once("(PostgreSQL)")?;
    let version = after.split_whitespace().next()?;
    let major: u32 = version.split('.').next()?.parse().ok()?;
    (major > 0).then(|| (major, version.to_string()))
}

/// Converts PostgreSQL `server_version_num` (e.g. `160004`) into major version (`16`).
pub fn get_postgres_major(server_version_num: u32) -> u32 {
    server_version_num / 10_000
}

/// Candidate directories searched for `pg_dump` and `pg_restore`:
/// when `BACKUP_POSTGRES_BIN_DIR` is explicitly set, honors it exclusively;
/// otherwise scans `/usr/libexec/postgresql<N>`, `/usr/lib/postgresql/<N>/bin`, and `PATH`.
pub fn candidate_postgres_bin_dirs(env: &EnvSource) -> Vec<PathBuf> {
    if let Some(custom) = env.get_non_empty(BACKUP_POSTGRES_BIN_DIR_ENV) {
        return vec![PathBuf::from(custom)];
    }
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |p: PathBuf| {
        if seen.insert(p.clone()) {
            dirs.push(p);
        }
    };
    for &major in SEARCHED_PG_MAJORS {
        push(PathBuf::from(format!("/usr/libexec/postgresql{major}")));
        push(PathBuf::from(format!("/usr/lib/postgresql/{major}/bin")));
    }
    if let Some(path_var) = env.get("PATH") {
        for entry in std::env::split_paths(path_var) {
            if !entry.as_os_str().is_empty() {
                push(entry);
            }
        }
    }
    dirs
}

/// Discovers installed `pg_dump`/`pg_restore` pairs across candidate directories, oldest major first.
pub fn find_postgres_tool_sets(env: &EnvSource) -> Vec<PostgresToolSet> {
    let mut by_major: BTreeMap<u32, PostgresToolSet> = BTreeMap::new();
    for dir in candidate_postgres_bin_dirs(env) {
        let pg_dump = dir.join("pg_dump");
        let pg_restore = dir.join("pg_restore");
        if !pg_dump.is_file() || !pg_restore.is_file() {
            continue;
        }
        let Ok(out) = std::process::Command::new(&pg_dump)
            .arg("--version")
            .output()
        else {
            continue;
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let Some((major, version)) = parse_postgres_tool_version(&stdout) else {
            continue;
        };
        by_major.entry(major).or_insert_with(|| PostgresToolSet {
            directory: dir,
            major,
            version,
            pg_dump,
            pg_restore,
        });
    }
    by_major.into_values().collect()
}

/// Picks the oldest tool set at least as new as `max(server_major, at_least_major)`.
pub fn pick_postgres_tool_set(
    tool_sets: &[PostgresToolSet],
    server_major: u32,
    at_least_major: u32,
) -> Result<&PostgresToolSet, String> {
    let needed = server_major.max(at_least_major);
    if let Some(found) = tool_sets.iter().find(|s| s.major >= needed) {
        return Ok(found);
    }
    match tool_sets.last() {
        None => Err(
            "pg_dump and pg_restore are not installed where OneUptime runs. Install the PostgreSQL client tools or set BACKUP_POSTGRES_BIN_DIR."
                .to_string(),
        ),
        Some(newest) => Err(format!(
            "PostgreSQL {needed} needs pg_dump {needed} or newer, and the newest here is {}. Update OneUptime, or set BACKUP_POSTGRES_BIN_DIR to newer PostgreSQL client tools.",
            newest.version
        )),
    }
}

/// Builds the minimal libpq child environment (`PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`,
/// `PGDATABASE`, `PGAPPNAME`, `PGCONNECT_TIMEOUT`) without leaking app secrets.
pub fn build_postgres_tool_env(settings: &PostgresSettings) -> Vec<(&'static str, String)> {
    vec![
        ("PGHOST", settings.host.clone()),
        ("PGPORT", settings.port.to_string()),
        ("PGUSER", settings.username.clone()),
        ("PGPASSWORD", settings.password.clone()),
        ("PGDATABASE", settings.database.clone()),
        ("PGAPPNAME", "oneuptime-backup".to_string()),
        ("PGCONNECT_TIMEOUT", "30".to_string()),
    ]
}

/// Extracts the most informative error line from a tool's `stderr`.
pub fn summarize_tool_error(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let chosen = lines
        .iter()
        .find(|l| l.contains("error:") || l.contains("FATAL:"))
        .or_else(|| lines.last())
        .copied()
        .unwrap_or("");
    chosen.chars().take(2000).collect()
}

/// Executes a discovered `pg_dump` or `pg_restore` binary with a scrubbed environment.
pub async fn run_postgres_tool(
    binary: &Path,
    args: &[&str],
    env_vars: &[(&str, String)],
) -> Result<Vec<u8>, String> {
    let mut cmd = tokio::process::Command::new(binary);
    // A run stopped (cancelled, or its worker shutting down) stops the tool with it.
    cmd.kill_on_drop(true);
    cmd.env_clear();
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    let output = cmd
        .args(args)
        .output()
        .await
        .map_err(|e| format!("{}: {e}", binary.display()))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let summary = summarize_tool_error(&stderr);
    Err(format!(
        "{} exited with {}: {}",
        binary.display(),
        output.status,
        summary
    ))
}

// ============================================================================
// PgGovernanceStore (Branding, Help & Support, TeamCompliance, SessionLength,
// AuditLogExport, Backup, CustomNotificationChannels, AdminHealth)
// ============================================================================

/// Evaluated team compliance status returned by `PgGovernanceStore`
/// (Node's `TeamComplianceStatusJSON`).
pub type PgTeamComplianceStatus = TeamComplianceStatusJson;

/// PostgreSQL & ClickHouse store backing all Enterprise governance domains.
pub struct PgGovernanceStore {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    cache: Option<Arc<dyn CacheBackend>>,
    branding_cache: RwLock<Option<BrandingSettings>>,
    help_cache: RwLock<Option<serde_json::Value>>,
    ssrf_policy: RwLock<SsrfPolicy>,
    backup_env: RwLock<EnvSource>,
    mailer: RwLock<Option<Arc<dyn BillingMailer>>>,
}

impl fmt::Debug for PgGovernanceStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgGovernanceStore")
            .field("has_cache", &self.cache.is_some())
            .field("has_branding_cache", &self.branding_cache.read().is_some())
            .field("has_help_cache", &self.help_cache.read().is_some())
            .finish_non_exhaustive()
    }
}

type BrandingRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

/// Loaded `"BackupSetting"` configuration row.
#[derive(Debug, Clone)]
struct PgBackupSettingRecord {
    destination_type: String,
    config: Map<String, Value>,
    secrets_raw: Option<String>,
    retention_in_days: i32,
    includes_clickhouse: bool,
}

impl Default for PgBackupSettingRecord {
    fn default() -> Self {
        Self {
            destination_type: "local".to_string(),
            config: Map::new(),
            secrets_raw: None,
            retention_in_days: 30,
            includes_clickhouse: false,
        }
    }
}

// ============================================================================
// Audit log export runs (Node's `ee/Server/AuditLogExport/AuditLogExporter.ts` and
// `AuditLogExportNotifications.ts`, #14512)
// ============================================================================

/// The most batches one export is sent in one run.
pub const AUDIT_LOG_EXPORT_MAX_BATCHES_PER_RUN: usize = 20;

/// How long one run goes on starting new batches; the job times out a minute later.
pub const AUDIT_LOG_EXPORT_RUN_BUDGET: Duration = Duration::from_secs(4 * 60);

/// Exports sent at the same time in one run.
pub const AUDIT_LOG_EXPORT_CONCURRENCY: usize = 4;

/// The lock that keeps one export to one worker: `mutex:AuditLogExport-<id>`.
pub const AUDIT_LOG_EXPORT_LOCK_NAMESPACE: &str = "AuditLogExport";

/// How long an export's lock lasts each time it is kept: longer than one batch can take.
pub const AUDIT_LOG_EXPORT_LOCK_TIMEOUT: Duration = Duration::from_secs(6 * 60);

/// How many times a delivery is tried when trying again can help.
pub const AUDIT_LOG_EXPORT_DELIVERY_ATTEMPTS: usize = 3;

/// Why a project's export does not run on OneUptime Cloud.
pub const AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE: &str = "Audit log export needs the Enterprise plan. It resumes, from where it stopped, when the project is back on the Enterprise plan.";

/// What a run needs beside the store.
#[derive(Clone, Copy)]
pub struct AuditLogExportRunOptions<'a> {
    /// Whether exports run at all here: with billing on always, self-hosted while the license
    /// covers audit logs.
    pub is_exporting_active: bool,
    /// OneUptime Cloud: a project's export runs only while it is on the Enterprise plan.
    pub is_billing_enabled: bool,
    /// Where each export's lock is taken.
    pub semaphore: &'a Semaphore,
    /// How long the run starts new batches.
    pub run_budget: Duration,
    /// The wait before a delivery is tried again.
    pub retry_delay: Duration,
    /// How long an export's lock lasts each time it is kept.
    pub lock_timeout: Duration,
    /// The dashboard's address, for the failure emails' buttons.
    pub dashboard_url: &'a str,
    /// The server's host, as the failure emails name it.
    pub host: &'a str,
}

impl fmt::Debug for AuditLogExportRunOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditLogExportRunOptions")
            .field("is_exporting_active", &self.is_exporting_active)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditLogExportRun {
    /// Why the run did nothing at all (`license`), when it did nothing.
    pub skipped: Option<&'static str>,
    /// Exports worked on.
    pub exports: u64,
    /// Batches delivered.
    pub batches: u64,
    /// Entries delivered.
    pub delivered: u64,
    /// Exports whose destination failed: each says so on its own row.
    pub destination_failures: u64,
    /// Exports an error stopped: the run fails, saying how many.
    pub failed: u64,
    /// The first of their errors.
    pub first_error: Option<String>,
}

/// What one export did in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AuditLogExportResult {
    delivered: u64,
    batches: u64,
    failure: Option<String>,
    skipped: Option<&'static str>,
}

impl AuditLogExportResult {
    fn skipped(why: Option<&'static str>) -> Self {
        Self {
            delivered: 0,
            batches: 0,
            failure: None,
            skipped: why,
        }
    }
}

/// An export's row, as a run reads it.
#[derive(Debug, Clone)]
struct AuditExportItem {
    id: Uuid,
    project_id: Option<Uuid>,
    name: String,
    destination_type: String,
    config: Map<String, Value>,
    secrets_raw: Option<String>,
    schema_version: i32,
    is_enabled: bool,
    starts_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    cursor_created_at: Option<DateTime<Utc>>,
    cursor_entry_id: Option<Uuid>,
    last_attempt_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    failing_since: Option<DateTime<Utc>>,
    consecutive_failure_count: i32,
}

/// Each destination as Node's `AuditLogExportDestinationCatalog` gives it: its type, its title,
/// the most entries and the most bytes one batch holds, and whether it is a stream.
const AUDIT_EXPORT_DESTINATIONS: [(&str, &str, usize, usize, bool); 6] = [
    ("s3", "Amazon S3", 5000, 16 * 1024 * 1024, false),
    (
        "s3-compatible",
        "S3-compatible storage",
        5000,
        16 * 1024 * 1024,
        false,
    ),
    (
        "google-cloud-storage",
        "Google Cloud Storage",
        5000,
        16 * 1024 * 1024,
        false,
    ),
    (
        "azure-blob-storage",
        "Azure Blob Storage",
        5000,
        16 * 1024 * 1024,
        false,
    ),
    ("webhook", "Webhook", 500, 512 * 1024, true),
    ("syslog", "Syslog", 500, 4 * 1024 * 1024, true),
];

/// A destination's title, the most entries and the most bytes one batch holds, and whether it
/// is a stream (sent each batch as soon as it is read) rather than files. A destination the
/// catalog does not know is read as files, named by its type: its delivery fails, saying so.
pub fn audit_export_destination(destination_type: &str) -> (String, usize, usize, bool) {
    AUDIT_EXPORT_DESTINATIONS
        .iter()
        .find(|(kind, ..)| *kind == destination_type)
        .map_or(
            (destination_type.to_string(), 5000, 16 * 1024 * 1024, false),
            |(_, title, entries, bytes, is_stream)| {
                (title.to_string(), *entries, *bytes, *is_stream)
            },
        )
}

/// The batch from what was read (Node's `toBatch`): every valid entry, in order, in the
/// export's schema version, up to the destination's byte limit - always at least one, so an
/// entry larger than the limit on its own still goes, alone. Each is its id, when it was
/// recorded, and the record sent.
pub fn audit_export_batch(
    rows: &[Value],
    schema_version: u8,
    max_bytes: usize,
) -> Vec<(String, DateTime<Utc>, Value)> {
    let mut records = Vec::new();
    let mut bytes = 0usize;
    let valid = rows.iter().filter_map(|row| {
        let id = row["_id"].as_str().filter(|id| !id.is_empty())?;
        Some((
            id,
            row["createdAt"].as_str().and_then(parse_ch_datetime)?,
            row,
        ))
    });
    for (id, created_at, row) in valid {
        let record = format_export_record(row, schema_version);
        let size = record.to_string().len() + 1;
        if !records.is_empty() && bytes + size > max_bytes {
            break;
        }
        bytes += size;
        records.push((id.to_string(), created_at, record));
    }
    records
}

/// How long a project keeps its audit log entries: 7 to 180 days, 7 unless set (Node's
/// `readAuditLogRetentionInDays`).
pub fn read_audit_log_retention_in_days(days: Option<i32>) -> i64 {
    days.map_or(7, |days| i64::from(days).clamp(7, 180))
}

/// Which email a run of failures is due (Node's `AuditLogExportFailureNotice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditExportFailureNotice {
    /// It has failed for thirty minutes.
    Failing,
    /// The first entry it has not sent is deleted within a day.
    LosingEntries,
}

/// When the losing-entries email is due: a day before the first unsent entry is deleted, and
/// never before the failing email (Node's `getAuditLogExportLosingNoticeAt`).
pub fn audit_export_losing_notice_at(
    failing_since: DateTime<Utc>,
    entries_lost_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let lost_at = entries_lost_at?;
    Some(std::cmp::max(
        failing_since + ChronoDuration::minutes(AUDIT_LOG_FAILING_ALERT_MINS),
        lost_at - ChronoDuration::hours(AUDIT_LOG_RETENTION_ALERT_HOURS),
    ))
}

/// The email this try of a run of failures is due, if any (Node's
/// `getAuditLogExportFailureNotice`): each once, on the first try past its time.
pub fn audit_export_failure_notice(
    failing_since: DateTime<Utc>,
    previous_failure_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    entries_lost_at: Option<DateTime<Utc>>,
) -> Option<AuditExportFailureNotice> {
    let before = previous_failure_at.filter(|at| *at >= failing_since);
    let is_before = |at: DateTime<Utc>| before.is_none_or(|before| before < at);
    if let Some(losing_at) = audit_export_losing_notice_at(failing_since, entries_lost_at) {
        if is_before(losing_at) && now >= losing_at {
            return Some(AuditExportFailureNotice::LosingEntries);
        }
    }
    let failing_at = failing_since + ChronoDuration::minutes(AUDIT_LOG_FAILING_ALERT_MINS);
    (is_before(failing_at) && now >= failing_at).then_some(AuditExportFailureNotice::Failing)
}

/// What a failure email says (Node's `buildAuditLogExportFailureEmail`).
#[derive(Debug)]
pub struct AuditExportFailureFacts<'a> {
    /// The email due.
    pub notice: AuditExportFailureNotice,
    /// The export's name.
    pub export_name: &'a str,
    /// Its destination's title.
    pub destination_title: String,
    /// Whether it is the instance's export (no project).
    pub is_instance_export: bool,
    /// Since when it fails.
    pub failing_since: DateTime<Utc>,
    /// When the oldest entry it has not sent was recorded.
    pub oldest_unsent_at: Option<DateTime<Utc>>,
    /// When the first of the entries it has not sent is deleted.
    pub entries_lost_at: Option<DateTime<Utc>>,
    /// The try's time.
    pub now: DateTime<Utc>,
    /// Why it failed.
    pub error: &'a str,
    /// How long its entries are kept now.
    pub retention_in_days: i64,
}

/// A failure email, ready for `AuditLogExportFailed.hbs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditExportFailureEmail {
    /// Its subject.
    pub subject: String,
    /// `warning` or `critical`.
    pub badge_type: &'static str,
    /// The badge's words.
    pub badge_text: &'static str,
    /// Its detail rows: title, text.
    pub details: Vec<(String, String)>,
    /// What to do.
    pub remediation: String,
}

impl AuditExportFailureEmail {
    /// The template's variables (Node's `emailVars`).
    pub fn vars(&self, host: &str) -> Map<String, Value> {
        let mut vars = Map::new();
        vars.insert("subject".to_string(), Value::String(self.subject.clone()));
        vars.insert(
            "badgeType".to_string(),
            Value::String(self.badge_type.to_string()),
        );
        vars.insert(
            "badgeText".to_string(),
            Value::String(self.badge_text.to_string()),
        );
        vars.insert("oneuptimeHost".to_string(), Value::String(host.to_string()));
        vars.insert(
            "remediation".to_string(),
            Value::String(self.remediation.clone()),
        );
        vars.insert(
            "healthPageButtonText".to_string(),
            Value::String("Open Audit Log Export".to_string()),
        );
        for (index, (title, text)) in self.details.iter().take(6).enumerate() {
            vars.insert(
                format!("detail{}Title", index + 1),
                Value::String(title.clone()),
            );
            vars.insert(
                format!("detail{}Text", index + 1),
                Value::String(text.clone()),
            );
        }
        vars
    }
}

fn format_audit_export_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %H:%M UTC").to_string()
}

/// Node's `buildAuditLogExportFailureEmail`.
pub fn build_audit_export_failure_email(
    facts: &AuditExportFailureFacts<'_>,
) -> AuditExportFailureEmail {
    #[derive(Clone, Copy, PartialEq)]
    enum Stage {
        Failing,
        Losing,
        Lost,
    }
    let retention_in_days = facts.retention_in_days.clamp(7, 180);
    let stage = match facts.entries_lost_at {
        None => Stage::Failing,
        Some(lost_at) if lost_at <= facts.now => Stage::Lost,
        Some(_) if facts.notice == AuditExportFailureNotice::LosingEntries => Stage::Losing,
        Some(_) => Stage::Failing,
    };
    let given_name = facts.export_name.trim();
    let name = if given_name.is_empty() {
        "audit log export"
    } else {
        given_name
    };
    let which = if given_name.is_empty() {
        "An audit log export".to_string()
    } else {
        format!("The audit log export \"{given_name}\"")
    };
    let whose = if facts.is_instance_export {
        " of your OneUptime instance"
    } else {
        ""
    };
    let ending = match stage {
        Stage::Failing => "is failing",
        Stage::Losing => "will start losing entries",
        Stage::Lost => "is losing entries",
    };
    let mut details = vec![
        ("Export: ".to_string(), name.to_string()),
        ("Destination: ".to_string(), facts.destination_title.clone()),
        (
            "Failing since: ".to_string(),
            format_audit_export_date(facts.failing_since),
        ),
    ];
    if let Some(oldest) = facts.oldest_unsent_at {
        details.push((
            "Oldest entry not sent: ".to_string(),
            format_audit_export_date(oldest),
        ));
    }
    if let (true, Some(lost_at)) = (stage != Stage::Failing, facts.entries_lost_at) {
        details.push((
            if stage == Stage::Lost {
                "Entries lost since: ".to_string()
            } else {
                "Entries lost from: ".to_string()
            },
            format!("about {}", format_audit_export_date(lost_at)),
        ));
    }
    details.push(("Why: ".to_string(), facts.error.to_string()));
    let longer_retention = if facts.is_instance_export {
        "A longer retention in a project's Settings > Security > Audit Logs > Settings only keeps that project's entries recorded after the change."
    } else {
        "A longer retention (Project Settings > Security > Audit Logs > Settings) only keeps the entries recorded after the change."
    };
    let kept_for = match facts.entries_lost_at {
        Some(lost_at) => format!(
            "the audit log starts deleting them from about {}.",
            format_audit_export_date(lost_at)
        ),
        None if facts.is_instance_export => {
            "entries stay in each project's audit log for as long as that project's retention."
                .to_string()
        }
        None => format!("the audit log keeps each entry for {retention_in_days} days."),
    };
    let remediation = match (stage, facts.entries_lost_at) {
        (Stage::Lost, Some(lost_at)) => format!("Fix the destination now, and the export sends the entries the audit log still keeps, oldest first. Since about {}, the entries this export has not sent are being deleted as they pass the audit log retention they were recorded with, and are never sent. {longer_retention}", format_audit_export_date(lost_at)),
        (Stage::Losing, Some(lost_at)) => format!("From about {}, the entries this export has not sent are deleted as they pass the audit log retention they were recorded with, and are never sent. Fix the destination before then, and the export sends them, oldest first. {longer_retention}", format_audit_export_date(lost_at)),
        _ => format!("Fix the destination, and the export sends every entry waiting for it, oldest first. Nothing is lost yet: {kept_for}"),
    };
    let (badge_type, badge_text) = match stage {
        Stage::Failing => ("warning", "Export failing"),
        Stage::Losing => ("critical", "Entries about to be lost"),
        Stage::Lost => ("critical", "Entries being lost"),
    };
    AuditExportFailureEmail {
        subject: format!("{which}{whose} {ending}"),
        badge_type,
        badge_text,
        details,
        remediation,
    }
}

/// The schedule of the backup settings: id, `isEnabled`, `frequency`, `timeOfDay`, `dayOfWeek`,
/// `nextBackupAt`, `retryBackupAt`, `includesClickhouse`, `isDrillEnabled`, `nextDrillAt` and
/// `destinationType`.
type BackupScheduleRow = (
    Uuid,
    bool,
    String,
    String,
    i32,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    bool,
    bool,
    Option<DateTime<Utc>>,
    String,
);

/// A queued run the backup scheduler started (`claim_next_backup_run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedBackupRun {
    /// The run's `BackupRun` row.
    pub id: Uuid,
    /// `backup`, `restore` or `drill`.
    pub kind: String,
    /// What queued it: `scheduled`, `manual`, ...
    pub trigger: String,
    /// The backup a restore restores.
    pub restored_backup_run_id: Option<Uuid>,
    /// When it started: a backup's name is made of it.
    pub started_at: DateTime<Utc>,
}

/// Why a backup, or a restore drill, failed before it started: the license does not include
/// backups (Node's `BACKUP_LICENSE_REQUIRED_MESSAGE`, which the backup an upgrade takes first
/// reads in the run's error).
pub const BACKUP_LICENSE_REQUIRED_MESSAGE: &str = "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";

/// A queued run a master admin cancelled before it started.
pub const BACKUP_CANCELLED_BEFORE_START_MESSAGE: &str =
    "Cancelled by a master admin before it started.";

/// A running backup a master admin cancelled.
pub const BACKUP_CANCELLED_MESSAGE: &str = "The backup was cancelled. Nothing it wrote was kept.";

/// Marks, in a scheduled backup's `runnerState`, the retry of one a restart cut short.
pub const SCHEDULED_RETRY_STATE_KEY: &str = "isScheduledRetry";

/// Why a run failed before it started: there are no backup settings (Node's runners' words).
pub fn backups_not_set_up_message(kind: &str) -> &'static str {
    if kind == "restore" {
        "Backups are not set up: set the destination the backup is at in Settings > Backups."
    } else {
        "Backups are not set up. Set a destination in Settings > Backups."
    }
}

/// What a running backup or restore drill a master admin cancelled says.
pub fn backup_cancelled_message(kind: &str) -> &'static str {
    if kind == "drill" {
        "The restore drill was cancelled. Nothing OneUptime uses was changed."
    } else {
        BACKUP_CANCELLED_MESSAGE
    }
}

impl PgGovernanceStore {
    /// Creates a new governance store over PostgreSQL, ClickHouse, and optional Valkey cache.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            cache,
            branding_cache: RwLock::new(None),
            help_cache: RwLock::new(None),
            ssrf_policy: RwLock::new(SsrfPolicy::default()),
            backup_env: RwLock::new(EnvSource::from_process_env().unwrap_or_default()),
            mailer: RwLock::new(None),
        }
    }

    /// Overrides the SSRF policy used for outbound custom-channel webhook & audit-export deliveries.
    pub fn set_webhook_ssrf_policy(&self, policy: SsrfPolicy) {
        *self.ssrf_policy.write() = policy;
    }

    /// Attaches an optional [`BillingMailer`] for Enterprise backup failure notifications.
    pub fn set_mailer(&self, mailer: Option<Arc<dyn BillingMailer>>) {
        *self.mailer.write() = mailer;
    }

    /// Configures the runtime environment used by Enterprise backup/restore handlers.
    pub fn set_backup_env(&self, env: EnvSource) {
        *self.backup_env.write() = env;
    }

    /// Returns a snapshot of the configured backup/restore runtime environment.
    pub fn backup_env(&self) -> EnvSource {
        self.backup_env.read().clone()
    }

    fn encryption_secrets(&self) -> (String, Option<String>) {
        let env = self.backup_env.read();
        let current = env
            .encryption_secret()
            .unwrap_or_else(|| "secret".to_string());
        let previous = env.previous_encryption_secret();
        (current, previous)
    }

    /// Reads white-label branding columns from zero `"GlobalConfig"` row and refreshes cache.
    pub async fn load_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        let row: Option<BrandingRow> = sqlx::query_as(
            r#"SELECT "brandingProductName", "brandingWebsiteUrl", "brandingLogo",
                      "brandingDarkLogo", "brandingFavicon", "brandingUpdatedAt"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let settings = match row {
            Some((name, website_url, logo, dark_logo, favicon, updated_at)) => BrandingSettings {
                product_name: name,
                website_url,
                logo_data_url: logo,
                dark_logo_data_url: dark_logo,
                favicon_data_url: favicon,
                updated_at,
            },
            None => BrandingSettings::default(),
        };
        *self.branding_cache.write() = Some(settings.clone());
        Ok(settings)
    }

    /// Writes validated white-label branding columns to zero `"GlobalConfig"` row and updates cache.
    pub async fn save_branding(&self, settings: &BrandingSettings) -> Result<(), sqlx::Error> {
        let updated_at = settings.updated_at.unwrap_or_else(Utc::now);
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "brandingProductName" = $2,
                   "brandingWebsiteUrl" = $3,
                   "brandingLogo" = $4,
                   "brandingDarkLogo" = $5,
                   "brandingFavicon" = $6,
                   "brandingUpdatedAt" = $7,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(&settings.product_name)
        .bind(&settings.website_url)
        .bind(&settings.logo_data_url)
        .bind(&settings.dark_logo_data_url)
        .bind(&settings.favicon_data_url)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        let mut stored = settings.clone();
        stored.updated_at = Some(updated_at);
        *self.branding_cache.write() = Some(stored);
        Ok(())
    }

    /// Returns the last loaded branding settings from cache.
    pub fn cached_branding(&self) -> Option<BrandingSettings> {
        self.branding_cache.read().clone()
    }

    /// Reads `"GlobalConfig"."helpAndSupport"` jsonb and updates the in-process cache.
    pub async fn load_help_and_support(&self) -> Result<Option<serde_json::Value>, sqlx::Error> {
        if let Some(cached) = self.help_cache.read().clone() {
            return Ok(Some(cached));
        }
        let val = self.load_help_and_support_fresh().await?;
        if let Some(ref v) = val {
            *self.help_cache.write() = Some(v.clone());
        }
        Ok(val)
    }

    /// Reads `"GlobalConfig"."helpAndSupport"` directly from PostgreSQL (bypassing cache).
    pub async fn load_help_and_support_fresh(
        &self,
    ) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar::<_, Option<serde_json::Value>>(
            r#"SELECT "helpAndSupport"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map(Option::flatten)
    }

    /// Saves `"GlobalConfig"."helpAndSupport"` jsonb and refreshes cache.
    pub async fn save_help_and_support(
        &self,
        settings: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(settings)
        .execute(&self.pool)
        .await?;
        *self.help_cache.write() = Some(settings.clone());
        Ok(())
    }

    /// Seeds `"GlobalConfig"."helpAndSupport"` from `HELP_AND_SUPPORT_*` environment variables
    /// on first boot when the column is still `NULL`, returning `true` if a row was seeded.
    pub async fn seed_help_and_support_from_env(
        &self,
        env: &EnvSource,
    ) -> Result<bool, sqlx::Error> {
        let seed = read_help_and_support_seed(env);
        let Some(seeded_json) = to_seeded_help_and_support_json(&seed) else {
            return Ok(false);
        };
        let res = sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "helpAndSupport" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "helpAndSupport" IS NULL"#,
        )
        .bind(Uuid::nil())
        .bind(&seeded_json)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() > 0 {
            *self.help_cache.write() = Some(seeded_json);
            return Ok(true);
        }
        Ok(false)
    }

    /// Loads fresh `"GlobalConfig"` fields and builds Node's `HelpAndSupportAnswerJSON`.
    pub async fn build_help_and_support_answer(
        &self,
        is_one_uptime_cloud: bool,
        is_product_renamed: bool,
    ) -> Result<HelpAndSupportAnswerJson, sqlx::Error> {
        type HelpRow = (
            Option<Value>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: Option<HelpRow> = sqlx::query_as(
            r#"SELECT "helpAndSupport", "adminNotificationEmail", "smtpHost", "smtpFromEmail"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let (stored, admin_email, smtp_host, smtp_from) = row.unwrap_or((None, None, None, None));
        let env = self.backup_env();
        let has_db_smtp = smtp_host.as_deref().is_some_and(|s| !s.trim().is_empty())
            && smtp_from.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_env_smtp = env.get_non_empty("GLOBAL_EMAIL_SMTP_HOST").is_some()
            && env.get_non_empty("GLOBAL_EMAIL_FROM_EMAIL").is_some();
        let can_send_email = has_db_smtp || has_env_smtp;
        Ok(build_help_and_support_answer(
            stored.as_ref(),
            is_one_uptime_cloud,
            admin_email,
            can_send_email,
            is_product_renamed,
            &env,
        ))
    }

    /// Clears the cached help-and-support settings.
    pub fn forget_help_and_support(&self) {
        *self.help_cache.write() = None;
    }

    /// Evaluates team compliance strictly scoped by `(team_id, project_id)` using Node's
    /// full 14-rule evaluator (`TeamComplianceEvaluator` + `TeamComplianceService`).
    pub async fn evaluate_team_compliance(
        &self,
        team_id: Uuid,
        project_id: Uuid,
        custom_channels_active: bool,
    ) -> Result<Option<PgTeamComplianceStatus>, sqlx::Error> {
        evaluate_team_compliance_pg(&self.pool, team_id, project_id, custom_channels_active).await
    }

    /// Previews how many distinct users would be signed out by `lengths` against live
    /// `"UserSession"` rows using the PostgreSQL database clock (`NOW()`), evaluating
    /// session lengths (`createdAt`), idle timeouts (`COALESCE("lastActiveAt", "createdAt")`),
    /// and standard vs SSO (`additionalInfo->>'isGlobalLogin' = 'false'`) rules.
    pub async fn preview_session_length_with_lengths(
        &self,
        lengths: &SessionLengths,
        caller_session_id: Option<Uuid>,
        caller_user_id: Option<Uuid>,
    ) -> Result<(usize, bool), sqlx::Error> {
        let Some(effective) = lengths.limits() else {
            return Ok((0, false));
        };
        let row: (i64, bool) = sqlx::query_as(
            r#"SELECT
                   COUNT(DISTINCT "userId")::bigint,
                   COALESCE(
                       BOOL_OR(
                           CASE
                               WHEN $5::uuid IS NOT NULL THEN _id = $5::uuid
                               WHEN $6::uuid IS NOT NULL THEN "userId" = $6::uuid
                               ELSE false
                           END
                       ),
                       false
                   )
               FROM "UserSession"
               WHERE "deletedAt" IS NULL
                 AND "isRevoked" = false
                 AND "refreshTokenExpiresAt" > NOW()
                 AND (
                     (
                         ("additionalInfo" ->> 'isGlobalLogin') IS DISTINCT FROM 'false'
                         AND (
                             ($1::int IS NOT NULL AND "createdAt" <= NOW() - make_interval(mins => $1::int))
                             OR ($2::int IS NOT NULL AND COALESCE("lastActiveAt", "createdAt") <= NOW() - make_interval(mins => $2::int))
                         )
                     )
                     OR (
                         ("additionalInfo" ->> 'isGlobalLogin') = 'false'
                         AND (
                             ($3::int IS NOT NULL AND "createdAt" <= NOW() - make_interval(mins => $3::int))
                             OR ($4::int IS NOT NULL AND COALESCE("lastActiveAt", "createdAt") <= NOW() - make_interval(mins => $4::int))
                         )
                     )
                 )"#,
        )
        .bind(effective.standard.length_in_minutes.map(|v| v as i32))
        .bind(effective.standard.idle_timeout_in_minutes.map(|v| v as i32))
        .bind(effective.sso.length_in_minutes.map(|v| v as i32))
        .bind(effective.sso.idle_timeout_in_minutes.map(|v| v as i32))
        .bind(caller_session_id)
        .bind(caller_user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((usize::try_from(row.0.max(0)).unwrap_or(0), row.1))
    }

    /// Previews how many distinct users would be signed out by `session_length_in_minutes`
    /// against live `"UserSession"` rows.
    pub async fn preview_session_length(
        &self,
        session_length_in_minutes: u64,
        caller_user_id: &str,
        _now: DateTime<Utc>,
    ) -> Result<(usize, bool), sqlx::Error> {
        let rule = SessionLengthRule {
            length_in_minutes: i64::try_from(session_length_in_minutes).ok(),
            idle_timeout_in_minutes: None,
        };
        let lengths = SessionLengths {
            standard: rule,
            sso: rule,
        };
        let user_uuid = Uuid::parse_str(caller_user_id).ok();
        self.preview_session_length_with_lengths(&lengths, None, user_uuid)
            .await
    }

    /// Queries ClickHouse `AuditLogV2` for the oldest `retentionDate` (scoped to `project_id` when given).
    pub async fn oldest_audit_retention_date(&self, project_id: Option<Uuid>) -> Option<String> {
        #[derive(Deserialize)]
        struct OldestAuditRow {
            oldest: Option<String>,
            cnt: u32,
        }
        let sql = match project_id {
            Some(pid) => format!(
                "SELECT min(retentionDate) AS oldest, toUInt32(count()) AS cnt FROM {AUDIT_LOG_CH_TABLE} WHERE projectId = '{pid}'"
            ),
            None => format!(
                "SELECT min(retentionDate) AS oldest, toUInt32(count()) AS cnt FROM {AUDIT_LOG_CH_TABLE}"
            ),
        };
        let rows = self
            .clickhouse
            .query_json_rows::<OldestAuditRow>(&sql)
            .await
            .ok()?;
        let first = rows.first()?;
        (first.cnt > 0).then(|| first.oldest.clone())?
    }

    /// One run of `AuditLogExport:ExportAuditLogs` (Node's `AuditLogExporter.exportAll`): every
    /// enabled export that is due is sent what was recorded since its cursor, up to twenty
    /// batches each, four exports at a time, starting no batch once the run's four minutes have
    /// passed. Nothing runs while exporting is not active (self-hosted: a license that includes
    /// audit logs). An export an error stopped - its lock not taken, the database, the audit
    /// log - is counted in the run's `failed`, with the first error; one whose destination
    /// failed records that on its own row, and its people are told when it keeps failing.
    pub async fn run_pending_audit_exports(
        &self,
        options: AuditLogExportRunOptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<AuditLogExportRun, sqlx::Error> {
        if !options.is_exporting_active {
            return Ok(AuditLogExportRun {
                skipped: Some("license"),
                ..AuditLogExportRun::default()
            });
        }
        let deadline = tokio::time::Instant::now() + options.run_budget;
        let due: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "AuditLogExport"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL
                 AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)
               ORDER BY _id ASC"#,
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;

        let outcomes: Vec<Result<AuditLogExportResult, String>> =
            futures::stream::iter(due.into_iter().map(|export_id| async move {
                if tokio::time::Instant::now() >= deadline {
                    return Ok(AuditLogExportResult::skipped(Some("deadline")));
                }
                self.export_with_lock(export_id, deadline, &options, now)
                    .await
            }))
            .buffer_unordered(AUDIT_LOG_EXPORT_CONCURRENCY)
            .collect()
            .await;

        let mut run = AuditLogExportRun::default();
        for outcome in outcomes {
            match outcome {
                Ok(result) => {
                    if result.skipped.is_none() {
                        run.exports += 1;
                    }
                    run.batches += result.batches;
                    run.delivered += result.delivered;
                    if result.failure.is_some() {
                        run.destination_failures += 1;
                    }
                }
                Err(err) => {
                    tracing::error!("AuditLogExport: an export failed unexpectedly: {err}");
                    run.failed += 1;
                    run.first_error.get_or_insert(err);
                }
            }
        }
        Ok(run)
    }

    /// One export, by one worker at a time (Node's `exportWithLock`): its lock is
    /// `mutex:AuditLogExport-<id>`. Fails when the lock could not be asked for at all (Valkey not
    /// reached): it was not sent this run, and no other worker sends it either.
    async fn export_with_lock(
        &self,
        export_id: Uuid,
        deadline: tokio::time::Instant,
        options: &AuditLogExportRunOptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<AuditLogExportResult, String> {
        let lock = match options
            .semaphore
            .lock(LockRequest {
                namespace: AUDIT_LOG_EXPORT_LOCK_NAMESPACE.to_string(),
                key: export_id.to_string(),
                lock_timeout: Some(options.lock_timeout),
                acquire_attempts_limit: Some(1),
                // Kept between batches, never on a timer.
                refresh_interval: Some(Duration::ZERO),
                ..LockRequest::default()
            })
            .await
        {
            Ok(lock) => lock,
            Err(err) if err.is_timeout() => {
                return Ok(AuditLogExportResult::skipped(Some("locked")));
            }
            Err(err) => {
                return Err(format!(
                    "the lock of audit log export {export_id} could not be taken ({err}): it was not sent this run"
                ));
            }
        };
        let result = self
            .export_one(export_id, deadline, options, &lock, now)
            .await;
        let _ = options.semaphore.release(&lock).await;
        result
    }

    async fn export_one(
        &self,
        export_id: Uuid,
        deadline: tokio::time::Instant,
        options: &AuditLogExportRunOptions<'_>,
        lock: &HeldLock,
        now: DateTime<Utc>,
    ) -> Result<AuditLogExportResult, String> {
        // Read again under the lock: the cursor another worker left is the one to go on from.
        let Some(mut item) = self
            .load_audit_export(export_id)
            .await
            .map_err(gov_err_str)?
            .filter(|item| item.is_enabled)
        else {
            return Ok(AuditLogExportResult::skipped(Some("disabled")));
        };
        let mut result = AuditLogExportResult::skipped(None);

        if options.is_billing_enabled {
            if let Some(project_id) = item.project_id {
                if !self
                    .is_on_enterprise_plan(project_id)
                    .await
                    .map_err(gov_err_str)?
                {
                    result.skipped = Some("plan");
                    if item.last_error.as_deref() != Some(AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE) {
                        sqlx::query(
                            r#"UPDATE "AuditLogExport" SET "lastError" = $2, "updatedAt" = NOW() WHERE _id = $1"#,
                        )
                        .bind(export_id)
                        .bind(AUDIT_LOG_EXPORT_PLAN_REQUIRED_MESSAGE)
                        .execute(&self.pool)
                        .await
                        .map_err(gov_err_str)?;
                    }
                    return Ok(result);
                }
            }
        }

        let (enc_secret, prev_secret) = self.encryption_secrets();
        let secrets = match decrypt_json_secrets(
            item.secrets_raw.as_deref(),
            &enc_secret,
            prev_secret.as_deref(),
        ) {
            Ok(secrets) => secrets,
            Err(err) => {
                self.record_audit_export_failure(&item, &err, None, options, now)
                    .await
                    .map_err(gov_err_str)?;
                result.failure = Some(err);
                return Ok(result);
            }
        };
        let (_, max_entries, max_bytes, is_stream) =
            audit_export_destination(&item.destination_type);
        let starts_at = item.starts_at.unwrap_or(item.created_at);
        let ssrf_policy = self.ssrf_policy.read().clone();
        let version = u8::try_from(item.schema_version.clamp(1, 3)).unwrap_or(1);

        while result.batches < AUDIT_LOG_EXPORT_MAX_BATCHES_PER_RUN as u64
            && tokio::time::Instant::now() < deadline
        {
            let until = now - ChronoDuration::seconds(AUDIT_LOG_EXPORT_SETTLE_SECS);
            if until < starts_at {
                break;
            }
            let rows = self
                .read_audit_entries_for_export(
                    item.project_id,
                    starts_at,
                    until,
                    item.cursor_created_at.zip(item.cursor_entry_id),
                    max_entries,
                )
                .await?;
            // Nothing more to send (no entry, or none the export can read).
            let records = audit_export_batch(&rows, version, max_bytes);
            let (Some(first), Some(last)) = (records.first(), records.last()) else {
                break;
            };
            let first_created_at = first.1;
            let is_everything_available = rows.len() < max_entries && records.len() == rows.len();
            if !is_stream
                && is_everything_available
                && (now - first_created_at).num_seconds() < AUDIT_LOG_OBJECT_FLUSH_AGE_SECS
            {
                // A file destination waits for a full batch or a five-minute-old entry.
                break;
            }
            let first_id = first.0.clone();
            let batch_digest = Sha256::digest(format!("{export_id}:{first_id}").as_bytes());
            let batch_id = format!("audit-{first_id}-{}", hex::encode(&batch_digest[..8]));
            let formatted: Vec<Value> = records.iter().map(|r| r.2.clone()).collect();
            if let Err(err) = deliver_audit_export_batch_with_retries(
                &item.destination_type,
                &item.config,
                &secrets,
                &batch_id,
                &formatted,
                &ssrf_policy,
                false,
                now,
                AUDIT_LOG_EXPORT_DELIVERY_ATTEMPTS,
                options.retry_delay,
            )
            .await
            {
                // The batch's first entry is the oldest one the export has not sent.
                self.record_audit_export_failure(
                    &item,
                    &err.message,
                    Some(first_created_at),
                    options,
                    now,
                )
                .await
                .map_err(gov_err_str)?;
                result.failure = Some(err.message);
                return Ok(result);
            }

            let next_cursor_at = last.1;
            let next_cursor_id = Uuid::parse_str(&last.0).ok();
            let delivered_at = now;
            let count = i32::try_from(records.len()).unwrap_or(i32::MAX);
            let moved = sqlx::query(
                r#"UPDATE "AuditLogExport"
                   SET "lastAttemptAt" = $2,
                       "lastExportedAt" = $2,
                       "exportedEntryCount" = "exportedEntryCount" + $3,
                       "cursorCreatedAt" = $4,
                       "cursorEntryId" = $5,
                       "consecutiveFailureCount" = 0,
                       "failingSince" = NULL,
                       "lastError" = NULL,
                       "nextAttemptAt" = NULL,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "cursorCreatedAt" IS NOT DISTINCT FROM $6
                     AND "cursorEntryId" IS NOT DISTINCT FROM $7"#,
            )
            .bind(export_id)
            .bind(delivered_at)
            .bind(count)
            .bind(next_cursor_at)
            .bind(next_cursor_id)
            .bind(item.cursor_created_at)
            .bind(item.cursor_entry_id)
            .execute(&self.pool)
            .await
            .map_err(gov_err_str)?;
            result.batches += 1;
            result.delivered += records.len() as u64;
            if moved.rows_affected() == 0 {
                // Someone moved the cursor since this run read it: the export was started again
                // from another date, or another worker sent it. This run stops.
                return Ok(result);
            }
            item.cursor_created_at = Some(next_cursor_at);
            item.cursor_entry_id = next_cursor_id;
            // Healthy again: a failure later in this run starts a new run of failures.
            item.consecutive_failure_count = 0;
            item.failing_since = None;
            item.last_attempt_at = Some(delivered_at);
            item.last_error = None;
            if !options.semaphore.keep_lock(lock).await.unwrap_or(false) {
                // The lock ran out: another worker may have the export now.
                return Ok(result);
            }
        }
        Ok(result)
    }

    /// An export's row, as a run reads it.
    async fn load_audit_export(
        &self,
        export_id: Uuid,
    ) -> Result<Option<AuditExportItem>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT _id, "projectId", COALESCE(name, '') AS name, "destinationType", config,
                      secrets, "schemaVersion", "isEnabled", "startsAt", "createdAt",
                      "cursorCreatedAt", "cursorEntryId", "lastAttemptAt", "lastError",
                      "failingSince", "consecutiveFailureCount"
               FROM "AuditLogExport"
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(export_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(AuditExportItem {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            destination_type: row.try_get("destinationType")?,
            config: row
                .try_get::<Option<Value>, _>("config")?
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default(),
            secrets_raw: row.try_get("secrets")?,
            schema_version: row.try_get("schemaVersion")?,
            is_enabled: row.try_get("isEnabled")?,
            starts_at: row.try_get("startsAt")?,
            created_at: row.try_get("createdAt")?,
            cursor_created_at: row.try_get("cursorCreatedAt")?,
            cursor_entry_id: row.try_get("cursorEntryId")?,
            last_attempt_at: row.try_get("lastAttemptAt")?,
            last_error: row.try_get("lastError")?,
            failing_since: row.try_get("failingSince")?,
            consecutive_failure_count: row.try_get("consecutiveFailureCount")?,
        }))
    }

    /// Whether a project is on the Enterprise plan, which an audit log export needs on
    /// OneUptime Cloud.
    async fn is_on_enterprise_plan(&self, project_id: Uuid) -> Result<bool, sqlx::Error> {
        let plan: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "planName" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(plan.flatten().as_deref() == Some("Enterprise"))
    }

    /// The entries an export has not sent, oldest first (Node's
    /// `AuditLogService.findEntriesForExport`): its project's (every project's for the
    /// instance's export), from its Export From to `until`, after its cursor.
    async fn read_audit_entries_for_export(
        &self,
        project_id: Option<Uuid>,
        starts_at: DateTime<Utc>,
        until: DateTime<Utc>,
        after: Option<(DateTime<Utc>, Uuid)>,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let mut where_parts = vec![
            format!("createdAt >= '{}'", format_ch_datetime(starts_at)),
            format!("createdAt <= '{}'", format_ch_datetime(until)),
        ];
        if let Some(pid) = project_id {
            where_parts.push(format!("projectId = '{pid}'"));
        }
        if let Some((at, id)) = after {
            let ts = format_ch_datetime(at);
            where_parts.push(format!(
                "(createdAt > '{ts}' OR (createdAt = '{ts}' AND _id > '{id}'))"
            ));
        }
        let sql = format!(
            "SELECT _id, createdAt, projectId, action, resourceType, resourceId, resourceName, \
             rootResourceType, rootResourceId, userId, userName, userEmail, userType, \
             apiKeyId, apiKeyName, mcpOAuthGrantId, mcpClientName, workflowId, workflowName, \
             changes \
             FROM {AUDIT_LOG_CH_TABLE} WHERE {} ORDER BY createdAt ASC, _id ASC LIMIT {limit}",
            where_parts.join(" AND ")
        );
        self.clickhouse
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|err| format!("the audit log could not be read: {err}"))
    }

    /// The soonest `retentionDate` stamped on the entries an export has not sent: each is
    /// deleted on its own stamp. `None` when the audit log cannot answer or none waits.
    async fn soonest_unsent_retention_date(
        &self,
        item: &AuditExportItem,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        let mut where_parts = vec![
            format!(
                "createdAt >= '{}'",
                format_ch_datetime(item.starts_at.unwrap_or(item.created_at))
            ),
            format!("createdAt <= '{}'", format_ch_datetime(now)),
        ];
        if let Some(pid) = item.project_id {
            where_parts.push(format!("projectId = '{pid}'"));
        }
        if let (Some(at), Some(id)) = (item.cursor_created_at, item.cursor_entry_id) {
            let ts = format_ch_datetime(at);
            where_parts.push(format!(
                "(createdAt > '{ts}' OR (createdAt = '{ts}' AND _id > '{id}'))"
            ));
        }
        let sql = format!(
            "SELECT toString(min(retentionDate)) AS soonest, toUInt32(count()) AS waiting FROM {AUDIT_LOG_CH_TABLE} WHERE {}",
            where_parts.join(" AND ")
        );
        let rows = self.clickhouse.query_json_rows::<Value>(&sql).await.ok()?;
        let row = rows.first()?;
        // Nothing waits (the entries went since the run read them): no entry to lose, and the
        // `min` of no row is ClickHouse's zero date, not a stamp.
        let waiting = row["waiting"].as_u64()?;
        (waiting > 0)
            .then(|| row["soonest"].as_str().and_then(parse_ch_datetime))
            .flatten()
    }

    /// The audit log retention an export's entries are kept for, as it is now: its project's,
    /// or for the instance's export the shortest of the projects that record audit logs (Node's
    /// `getAuditLogExportRetentionInDays`).
    async fn audit_export_retention_in_days(&self, item: &AuditExportItem) -> i64 {
        let days: Option<Option<Option<i32>>> = match item.project_id {
            Some(pid) => sqlx::query_scalar(
                r#"SELECT "auditLogsRetentionInDays" FROM "Project" WHERE _id = $1"#,
            )
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
            .ok(),
            None => sqlx::query_scalar(
                r#"SELECT "auditLogsRetentionInDays" FROM "Project"
                   WHERE "enableAuditLogs" = true AND "deletedAt" IS NULL
                   ORDER BY "auditLogsRetentionInDays" ASC NULLS LAST
                   LIMIT 1"#,
            )
            .fetch_optional(&self.pool)
            .await
            .ok(),
        };
        read_audit_log_retention_in_days(days.flatten().flatten())
    }

    /// A failure, the time it is tried again, and since when it fails (Node's
    /// `recordFailure`); then the email a run of failures is due, if any. `oldest_unsent_at` is
    /// when the oldest entry the export has not sent was recorded, when the failed batch says
    /// it.
    async fn record_audit_export_failure(
        &self,
        item: &AuditExportItem,
        message: &str,
        oldest_unsent_at: Option<DateTime<Utc>>,
        options: &AuditLogExportRunOptions<'_>,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let failures = item.consecutive_failure_count.saturating_add(1);
        let failing_since = item.failing_since.unwrap_or(now);
        sqlx::query(
            r#"UPDATE "AuditLogExport"
               SET "lastAttemptAt" = $2,
                   "lastError" = $3,
                   "failingSince" = $4,
                   "consecutiveFailureCount" = $5,
                   "nextAttemptAt" = $6,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(item.id)
        .bind(now)
        .bind(message)
        .bind(failing_since)
        .bind(failures)
        .bind(now + ChronoDuration::minutes(export_backoff_minutes(failures)))
        .execute(&self.pool)
        .await?;
        self.notify_audit_export_failure(
            item,
            message,
            failing_since,
            now,
            oldest_unsent_at,
            options,
        )
        .await;
        Ok(())
    }

    /// The email a run of failures is due now, if any (Node's `notifyFailure`): after thirty
    /// minutes of failures, and again a day before the first entry the export has not sent is
    /// deleted. To the project's owners, or for the instance's export to its master admins.
    /// Never fails: telling people must not stop the export.
    async fn notify_audit_export_failure(
        &self,
        item: &AuditExportItem,
        message: &str,
        failing_since: DateTime<Utc>,
        now: DateTime<Utc>,
        oldest_unsent_at: Option<DateTime<Utc>>,
        options: &AuditLogExportRunOptions<'_>,
    ) {
        if now - failing_since < ChronoDuration::minutes(AUDIT_LOG_FAILING_ALERT_MINS) {
            return;
        }
        let Some(mailer) = self.mailer.read().clone() else {
            return;
        };
        let retention_in_days = self.audit_export_retention_in_days(item).await;
        let oldest_unsent_at = match oldest_unsent_at {
            Some(at) => Some(at),
            None => match self
                .read_audit_entries_for_export(
                    item.project_id,
                    item.starts_at.unwrap_or(item.created_at),
                    now,
                    item.cursor_created_at.zip(item.cursor_entry_id),
                    1,
                )
                .await
            {
                Ok(rows) => rows
                    .first()
                    .and_then(|row| row["createdAt"].as_str())
                    .and_then(parse_ch_datetime),
                Err(_) => Some(failing_since),
            },
        };
        let entries_lost_at = match oldest_unsent_at {
            Some(oldest) => Some(
                self.soonest_unsent_retention_date(item, now)
                    .await
                    .unwrap_or(oldest + ChronoDuration::days(retention_in_days)),
            ),
            None => None,
        };
        // The try before this one belongs to this run of failures only if it failed.
        let previous_failure_at = item.failing_since.and(item.last_attempt_at);
        let Some(notice) =
            audit_export_failure_notice(failing_since, previous_failure_at, now, entries_lost_at)
        else {
            return;
        };
        let email = build_audit_export_failure_email(&AuditExportFailureFacts {
            notice,
            export_name: &item.name,
            destination_title: audit_export_destination(&item.destination_type).0,
            is_instance_export: item.project_id.is_none(),
            failing_since,
            oldest_unsent_at,
            entries_lost_at,
            now,
            error: message,
            retention_in_days,
        });
        let base = options.dashboard_url.trim_end_matches('/');
        let mut vars = email.vars(options.host);
        let recipients: Vec<String> = match item.project_id {
            None => {
                // Node's `sendInstanceHealthNotificationToMasterAdmins`: no links without a host.
                let has_host = !options.host.is_empty();
                let home = if has_host {
                    base.to_string()
                } else {
                    String::new()
                };
                let link = if has_host {
                    format!("{base}/admin/settings/audit-log-export")
                } else {
                    String::new()
                };
                vars.insert("homeURL".to_string(), Value::String(home));
                vars.insert("healthPageLink".to_string(), Value::String(link));
                load_master_admins(&self.pool)
                    .await
                    .into_iter()
                    .map(|(_, email, _)| email)
                    .collect()
            }
            Some(project_id) => {
                let project_name: Option<String> =
                    sqlx::query_scalar(r#"SELECT name FROM "Project" WHERE _id = $1"#)
                        .bind(project_id)
                        .fetch_optional(&self.pool)
                        .await
                        .ok()
                        .flatten();
                vars.insert(
                    "healthPageLink".to_string(),
                    Value::String(format!(
                        "{base}/dashboard/{project_id}/settings/audit-logs/export"
                    )),
                );
                vars.insert(
                    "reasonText".to_string(),
                    Value::String(format!(
                        "You are receiving this email because you are an owner of the project {}, which exports its audit log.",
                        // Its row goes with it (`ON DELETE CASCADE`): its id only if the
                        // database did not answer.
                        project_name.unwrap_or(project_id.to_string())
                    )),
                );
                // The people who hold Project Owner (Node's `ProjectService.getOwners`).
                let service = PgService::new(
                    Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
                    PgServiceConfig::default(),
                );
                match project_people::owners(&service, project_id).await {
                    Ok(owners) => owners.into_iter().filter_map(|owner| owner.email).collect(),
                    Err(err) => {
                        let message = format!("AuditLogExport: could not tell anyone that export {} is failing: its project's owners could not be read ({err}).", item.id);
                        tracing::error!("{message}");
                        Vec::new()
                    }
                }
            }
        };
        for recipient in recipients {
            if let Err(err) = mailer
                .send_template(
                    &recipient,
                    &email.subject,
                    "AuditLogExportFailed.hbs",
                    vars.clone(),
                    item.project_id,
                )
                .await
            {
                let message = format!(
                    "AuditLogExport: could not email {recipient} that export {} is failing: {err}",
                    item.id
                );
                tracing::error!("{message}");
            }
        }
    }

    /// Lists `"BackupRun"` rows from PostgreSQL.
    pub async fn list_backup_runs(&self) -> Result<Vec<serde_json::Value>, sqlx::Error> {
        type BackupRunRow = (
            Uuid,
            String,
            String,
            String,
            Option<String>,
            Option<i64>,
            Option<i64>,
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
            Option<String>,
        );
        let rows: Vec<BackupRunRow> = sqlx::query_as(
            r#"SELECT _id, kind, trigger, status, location, "postgresSizeInBytes",
                      "clickhouseSizeInBytes", "startedAt", "finishedAt", error
                   FROM "BackupRun"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 100"#,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    kind,
                    trigger,
                    status,
                    location,
                    pg_size,
                    ch_size,
                    started,
                    finished,
                    error,
                )| {
                    serde_json::json!({
                        "id": id.to_string(),
                        "kind": kind,
                        "trigger": trigger,
                        "status": status,
                        "location": location,
                        "postgresSizeInBytes": pg_size,
                        "clickhouseSizeInBytes": ch_size,
                        "startedAt": started,
                        "finishedAt": finished,
                        "error": error,
                    })
                },
            )
            .collect())
    }

    async fn insert_queued_backup_run(
        &self,
        kind: &str,
        trigger: &str,
        user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<(Uuid, serde_json::Value), sqlx::Error> {
        let id = Uuid::new_v4();
        let name = format_backup_name(now, id);
        sqlx::query(
            r#"INSERT INTO "BackupRun"
               (_id, version, kind, trigger, status, name, "startedAt", "createdByUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(kind)
        .bind(trigger)
        .bind(BACKUP_STATUS_QUEUED)
        .bind(&name)
        .bind(now)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok((
            id,
            serde_json::json!({
                "id": id.to_string(),
                "kind": kind,
                "trigger": trigger,
                "status": BACKUP_STATUS_QUEUED,
                "name": name,
                "startedAt": now,
            }),
        ))
    }

    /// Inserts a queued `"BackupRun"` row into PostgreSQL using Node's exact `status = 'queued'`.
    pub async fn create_backup_run(
        &self,
        kind: &str,
        trigger: &str,
        user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<serde_json::Value, sqlx::Error> {
        Ok(self
            .insert_queued_backup_run(kind, trigger, user_id, now)
            .await?
            .1)
    }

    async fn load_backup_setting_record(&self) -> PgBackupSettingRecord {
        self.load_backup_setting()
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    #[allow(clippy::type_complexity)]
    fn build_storage_for_setting(
        &self,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
    ) -> Result<(Box<dyn BackupStorageBackend>, Map<String, Value>), String> {
        let (enc_secret, prev_secret) = self.encryption_secrets();
        let secrets = decrypt_json_secrets(
            setting.secrets_raw.as_deref(),
            &enc_secret,
            prev_secret.as_deref(),
        )?;
        let backend = build_backup_storage_backend(
            &setting.destination_type,
            &setting.config,
            &secrets,
            env,
        )?;
        Ok((backend, secrets))
    }

    async fn select_postgres_tools(
        &self,
        env: &EnvSource,
    ) -> Result<(PostgresToolSet, Vec<(&'static str, String)>, u32, String), String> {
        let version_num: String = sqlx::query_scalar("SHOW server_version_num")
            .fetch_one(&self.pool)
            .await
            .map_err(gov_err_str)?;
        let server_major = version_num
            .parse::<u32>()
            .map(get_postgres_major)
            .unwrap_or(0);
        let tools = find_postgres_tool_sets(env);
        let picked = pick_postgres_tool_set(&tools, server_major, 0)?.clone();
        let pg_cfg = DatastoreConfig::from_env(env).postgres;
        let db_name = pg_cfg.database.clone();
        let tool_env = build_postgres_tool_env(&pg_cfg);
        Ok((picked, tool_env, server_major, db_name))
    }

    async fn notify_backup_failure(&self, run_id: Uuid, err_msg: &str) {
        let mailer = self.mailer.read().clone();
        let Some(mailer) = mailer else {
            return;
        };
        let admins: Vec<String> = sqlx::query_scalar(
            r#"SELECT email FROM "User"
               WHERE "isMasterAdmin" = true AND "deletedAt" IS NULL AND email IS NOT NULL"#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        for email in admins {
            let mut vars = serde_json::Map::new();
            vars.insert(
                "title".to_string(),
                Value::String("OneUptime backup failed".to_string()),
            );
            vars.insert(
                "message".to_string(),
                Value::String(format!("Backup run {run_id} failed: {err_msg}")),
            );
            let _ = mailer
                .send_template(
                    &email,
                    "OneUptime backup failed",
                    "SimpleMessage.hbs",
                    vars,
                    None,
                )
                .await;
        }
    }

    #[allow(clippy::type_complexity)]
    async fn execute_backup_dump(
        &self,
        run_id: Uuid,
        trigger: &str,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
        now: DateTime<Utc>,
    ) -> Result<(Option<String>, Option<i64>, Option<i64>, Option<Value>), String> {
        let (backend, secrets) = self.build_storage_for_setting(setting, env)?;
        let (tool, tool_env, server_major, db_name) = self.select_postgres_tools(env).await?;
        let backup_name = format_backup_name(now, run_id);
        let folder_prefix = format!("{}{backup_name}/", backend.folder_prefix());
        let pg_object_key = format!("{folder_prefix}{BACKUP_POSTGRES_FILE_NAME}");
        let manifest_object_key = format!("{folder_prefix}{BACKUP_MANIFEST_FILE_NAME}");

        // Stream pg_dump directly to a temporary staging file (NEVER buffered in RAM!).
        let staging_dir = std::env::temp_dir().join(format!("oneuptime-backup-stage-{run_id}"));
        tokio::fs::create_dir_all(&staging_dir)
            .await
            .map_err(gov_err_str)?;
        let local_dump = staging_dir.join(BACKUP_POSTGRES_FILE_NAME);
        let dump_result = async {
            let (size_u64, sha256) =
                stream_pg_dump_to_file(&tool.pg_dump, &local_dump, &tool_env).await?;
            // Verify custom-format archive TOC via `pg_restore --list` before publishing.
            let _toc_count = verify_pg_dump_toc(&tool.pg_restore, &local_dump, &tool_env).await?;
            // Stream upload from staging file to configured S3 / Azure / GCS / local storage.
            backend
                .put_file(
                    &pg_object_key,
                    &local_dump,
                    size_u64,
                    &sha256,
                    "application/octet-stream",
                )
                .await?;

            // Optional ClickHouse native BACKUP DATABASE to the same off-site storage.
            let mut ch_size: Option<i64> = None;
            let mut ch_manifest: Option<Value> = None;
            if setting.includes_clickhouse && setting.destination_type != "local" {
                let ch_folder_key = format!("{folder_prefix}{BACKUP_CLICKHOUSE_FOLDER_NAME}");
                let engine = build_clickhouse_engine_clause(
                    &setting.destination_type,
                    &setting.config,
                    &secrets,
                    &ch_folder_key,
                )?;
                let ch_db = env
                    .get_non_empty("CLICKHOUSE_DATABASE")
                    .unwrap_or_else(|| "oneuptime".to_string());
                let ch_cluster = env.get_non_empty("CLICKHOUSE_CLUSTER_NAME");
                let backup_sql = build_clickhouse_backup_sql(
                    &ch_db,
                    ch_cluster.as_deref(),
                    &engine,
                    &format!("oneuptime-{run_id}"),
                );
                self.clickhouse
                    .execute(&backup_sql)
                    .await
                    .map_err(|e| format!("ClickHouse backup failed: {e}"))?;
                ch_size = Some(0);
                ch_manifest = Some(serde_json::json!({
                    "folder": BACKUP_CLICKHOUSE_FOLDER_NAME,
                    "database": ch_db,
                    "serverVersion": "clickhouse",
                    "sizeInBytes": 0,
                    "fileCount": 1,
                }));
            }

            let finished_at = Utc::now();
            let manifest = build_backup_manifest(
                run_id,
                &backup_name,
                trigger,
                now,
                finished_at,
                &db_name,
                &server_major.to_string(),
                &tool.version,
                size_u64,
                &sha256,
                ch_manifest,
            );
            // Write manifest.json LAST so incomplete uploads are never mistaken for complete backups.
            let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(gov_err_str)?;
            backend
                .put_bytes(&manifest_object_key, &manifest_bytes, "application/json")
                .await?;

            // Enforce retention policy by deleting expired backup folders while preserving newest.
            if let Ok(all_keys) = backend.list_prefix(backend.folder_prefix()).await {
                let mut folder_names: BTreeSet<String> = BTreeSet::new();
                for k in all_keys {
                    let rest = k.strip_prefix(backend.folder_prefix()).unwrap_or(&k);
                    if let Some((folder_name, _)) = rest.split_once('/') {
                        if is_backup_name(folder_name) {
                            folder_names.insert(folder_name.to_string());
                        }
                    }
                }
                let names_vec: Vec<String> = folder_names.into_iter().collect();
                for expired in select_expired_backup_names(
                    &names_vec,
                    i64::from(setting.retention_in_days),
                    now,
                ) {
                    let _ = backend
                        .delete_prefix(&format!("{}{expired}/", backend.folder_prefix()))
                        .await;
                }
            }

            let size = i64::try_from(size_u64).unwrap_or(i64::MAX);
            let location = backend.display_location(&pg_object_key);
            Ok((Some(location), Some(size), ch_size, Some(manifest)))
        }
        .await;

        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        if dump_result.is_err() {
            // Clean up any partial artifacts at destination on failure.
            let _ = backend.delete_prefix(&folder_prefix).await;
        }
        dump_result
    }

    async fn resolve_dump_to_local_file(
        &self,
        artifact_location: &str,
        manifest: Option<&Value>,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
        staging_dir: &Path,
    ) -> Result<PathBuf, String> {
        let trimmed = artifact_location.trim();
        if trimmed.is_empty() {
            return Err("Backup artifact location is missing".to_string());
        }
        if setting.destination_type == "local"
            && !trimmed.starts_with("s3://")
            && !trimmed.starts_with("azure://")
        {
            let base_dir = resolve_backup_storage_dir(
                setting.config.get("path").and_then(Value::as_str),
                env,
            )?;
            let safe = verify_safe_artifact_path(trimmed, &base_dir)?;
            return Ok(safe);
        }
        let (backend, _) = self.build_storage_for_setting(setting, env)?;
        let object_key =
            extract_object_key_from_location(trimmed, manifest, backend.folder_prefix());
        tokio::fs::create_dir_all(staging_dir)
            .await
            .map_err(gov_err_str)?;
        let local_dump = staging_dir.join(BACKUP_POSTGRES_FILE_NAME);
        let _ = backend.get_to_file(&object_key, &local_dump).await?;
        if let Some(expected_sha) = manifest
            .and_then(|m| m["postgres"]["sha256"].as_str())
            .filter(|s| s.len() == 64)
        {
            let (_, actual_sha) = compute_file_sha256(&local_dump).await?;
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                return Err("Backup SHA-256 checksum mismatch before restore".to_string());
            }
        }
        Ok(local_dump)
    }

    async fn execute_backup_restore(
        &self,
        artifact_location: &str,
        manifest: Option<&Value>,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
    ) -> Result<(Option<String>, Option<i64>, Option<serde_json::Value>), String> {
        let staging_dir =
            std::env::temp_dir().join(format!("oneuptime-restore-stage-{}", Uuid::new_v4()));
        let restore_res = async {
            let local_dump = self
                .resolve_dump_to_local_file(artifact_location, manifest, setting, env, &staging_dir)
                .await?;
            let (tool, tool_env, _, db_name) = self.select_postgres_tools(env).await?;
            // ALWAYS pass `--dbname=<db_name>` so pg_restore 12+ succeeds!
            run_pg_restore_to_dbname(&tool.pg_restore, &local_dump, &db_name, &tool_env).await?;

            // Restore ClickHouse when the backup manifest includes ClickHouse on off-site storage.
            if let Some(ch_info) = manifest
                .and_then(|m| m.get("clickhouse"))
                .filter(|v| v.is_object())
            {
                if setting.destination_type != "local" {
                    let (_, secrets) = self.build_storage_for_setting(setting, env)?;
                    let backup_name = manifest
                        .and_then(|m| m["name"].as_str())
                        .unwrap_or_default();
                    let folder = crate::backup_engine::normalize_backup_folder(
                        setting.config.get("folder").and_then(Value::as_str),
                    );
                    let ch_key = format!("{folder}{backup_name}/{BACKUP_CLICKHOUSE_FOLDER_NAME}");
                    let engine = build_clickhouse_engine_clause(
                        &setting.destination_type,
                        &setting.config,
                        &secrets,
                        &ch_key,
                    )?;
                    let ch_db = ch_info["database"].as_str().unwrap_or("oneuptime");
                    let ch_cluster = env.get_non_empty("CLICKHOUSE_CLUSTER_NAME");
                    let restore_sql = build_clickhouse_restore_sql(
                        ch_db,
                        ch_cluster.as_deref(),
                        &engine,
                        &format!("oneuptime-restore-{}", Uuid::new_v4()),
                    );
                    self.clickhouse
                        .execute(&restore_sql)
                        .await
                        .map_err(|e| format!("ClickHouse restore failed: {e}"))?;
                }
            }

            Ok((
                Some(artifact_location.to_string()),
                None,
                Some(serde_json::json!({ "restoredWithToolVersion": tool.version })),
            ))
        }
        .await;
        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        restore_res
    }

    async fn execute_backup_drill(
        &self,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
    ) -> Result<(Option<String>, Option<i64>, Option<serde_json::Value>), String> {
        let newest: Option<(Uuid, Option<String>, Option<Value>)> = sqlx::query_as(
            r#"SELECT _id, location, manifest FROM "BackupRun"
               WHERE kind = 'backup' AND status = $1 AND "deletedAt" IS NULL
               ORDER BY "finishedAt" DESC NULLS LAST, "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(BACKUP_STATUS_SUCCEEDED)
        .fetch_optional(&self.pool)
        .await
        .map_err(gov_err_str)?;
        let Some((src_id, Some(loc), manifest)) = newest else {
            return Err("No succeeded backup available for restore drill".to_string());
        };
        let staging_dir =
            std::env::temp_dir().join(format!("oneuptime-drill-stage-{}", Uuid::new_v4()));
        let res = async {
            let local_dump = self
                .resolve_dump_to_local_file(&loc, manifest.as_ref(), setting, env, &staging_dir)
                .await?;
            let (tool, tool_env, _, _) = self.select_postgres_tools(env).await?;
            let toc_entries = verify_pg_dump_toc(&tool.pg_restore, &local_dump, &tool_env).await?;
            Ok((
                Some(loc),
                None,
                Some(serde_json::json!({
                    "verifiedBackupRunId": src_id.to_string(),
                    "tocEntries": toc_entries,
                    "toolVersion": tool.version,
                })),
            ))
        }
        .await;
        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        res
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    async fn run_backup_or_restore(
        &self,
        run_id: Uuid,
        kind: &str,
        trigger: &str,
        restored_backup_run_id: Option<Uuid>,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
        now: DateTime<Utc>,
    ) -> Result<(Option<String>, Option<i64>, Option<i64>, Option<Value>), String> {
        if kind == "restore" {
            let Some(src_id) = restored_backup_run_id else {
                return Err("Restore run is missing restoredBackupRunId".to_string());
            };
            let src: Option<(Option<String>, Option<Value>)> = sqlx::query_as(
                r#"SELECT location, manifest FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
            )
            .bind(src_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(gov_err_str)?;
            let Some((Some(loc), manifest)) = src else {
                return Err("Source backup has no artifact location".to_string());
            };
            let (loc_out, size, m) =
                Box::pin(self.execute_backup_restore(&loc, manifest.as_ref(), setting, env))
                    .await?;
            return Ok((loc_out, size, None, m));
        }
        if kind == "drill" {
            let (loc_out, size, m) = Box::pin(self.execute_backup_drill(setting, env)).await?;
            return Ok((loc_out, size, None, m));
        }
        Box::pin(self.execute_backup_dump(run_id, trigger, setting, env, now)).await
    }

    /// The backup settings, if there are any: the newest row (Node's `getSetting`).
    async fn load_backup_setting(&self) -> Result<Option<PgBackupSettingRecord>, sqlx::Error> {
        type SettingRow = (String, Option<Value>, Option<String>, i32, bool);
        let row: Option<SettingRow> = sqlx::query_as(
            r#"SELECT "destinationType", config, secrets, "retentionInDays", "includesClickhouse"
               FROM "BackupSetting"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(
                destination_type,
                config_val,
                secrets_raw,
                retention_in_days,
                includes_clickhouse,
            )| {
                PgBackupSettingRecord {
                    destination_type,
                    config: config_val
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default(),
                    secrets_raw,
                    retention_in_days,
                    includes_clickhouse,
                }
            },
        ))
    }

    /// The schedule of the backup settings, if there are any.
    async fn load_backup_schedule(&self) -> Result<Option<BackupScheduleRow>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT _id, "isEnabled", frequency, "timeOfDay", "dayOfWeek", "nextBackupAt",
                      "retryBackupAt", "includesClickhouse", "isDrillEnabled", "nextDrillAt",
                      "destinationType"
               FROM "BackupSetting"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await
    }

    /// Runs that say they are running and whose worker stopped saying it is alive - no
    /// heartbeat for three minutes - but `current`, the one this worker runs: failed, with what
    /// a backup had written deleted, and a scheduled backup a restart cut short run again ten
    /// minutes later, once (Node's `recoverStaleRuns`). Returns how many.
    pub async fn recover_stale_backup_runs(
        &self,
        current: Option<Uuid>,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        type StaleRow = (
            Uuid,
            String,
            String,
            Option<Value>,
            Option<String>,
            Option<String>,
        );
        let stale_cutoff = now - ChronoDuration::seconds(BACKUP_STALE_RUN_SECS);
        let stale: Vec<StaleRow> = sqlx::query_as(
            r#"SELECT _id, kind, trigger, "runnerState", name, "destinationType" FROM "BackupRun"
               WHERE status = $1 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR _id <> $2)
                 AND (COALESCE("heartbeatAt", "startedAt") IS NULL
                      OR COALESCE("heartbeatAt", "startedAt") < $3)"#,
        )
        .bind(BACKUP_STATUS_RUNNING)
        .bind(current)
        .bind(stale_cutoff)
        .fetch_all(&self.pool)
        .await?;

        let mut recovered = 0u64;
        for (run_id, kind, trigger, runner_state, name, destination_type) in stale {
            let stopped = match kind.as_str() {
                "restore" => "OneUptime stopped while this restore ran (it may have been restarted). It may have restored part of the backup: check the data, and restore again.".to_string(),
                "drill" => "OneUptime stopped while this restore drill ran (it may have been restarted).".to_string(),
                _ => match self
                    .delete_interrupted_backup(name.as_deref(), destination_type.as_deref())
                    .await
                {
                    Some(()) => "OneUptime stopped while this backup ran (it may have been restarted). What it had written was deleted.".to_string(),
                    None => "OneUptime stopped while this backup ran (it may have been restarted).".to_string(),
                },
            };
            let message = if kind == "backup" {
                let retry = self
                    .retry_interrupted_backup(
                        &trigger,
                        runner_state.as_ref(),
                        is_backups_active,
                        now,
                    )
                    .await?;
                format!("{stopped} {retry}")
            } else {
                stopped
            };
            let failed = sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = $2, "finishedAt" = $3, error = $4, "updatedAt" = NOW()
                   WHERE _id = $1 AND status = $5"#,
            )
            .bind(run_id)
            .bind(BACKUP_STATUS_FAILED)
            .bind(now)
            .bind(&message)
            .bind(BACKUP_STATUS_RUNNING)
            .execute(&self.pool)
            .await?;
            if failed.rows_affected() > 0 {
                self.notify_backup_failure(run_id, &message).await;
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    /// Deletes what a backup a restart cut short had written, when it wrote it to the
    /// destination the settings name now. `None` when there was nothing it could delete there.
    async fn delete_interrupted_backup(
        &self,
        name: Option<&str>,
        destination_type: Option<&str>,
    ) -> Option<()> {
        let (name, destination_type) = (name?, destination_type?);
        let setting = self.load_backup_setting().await.ok()??;
        (setting.destination_type == destination_type).then_some(())?;
        self.delete_backup_folder(&setting, &self.backup_env(), name)
            .await
    }

    /// Deletes a backup's folder at the destination of `setting`.
    async fn delete_backup_folder(
        &self,
        setting: &PgBackupSettingRecord,
        env: &EnvSource,
        name: &str,
    ) -> Option<()> {
        let (backend, _) = self.build_storage_for_setting(setting, env).ok()?;
        let prefix = format!("{}{name}/", backend.folder_prefix());
        backend.delete_prefix(&prefix).await.ok().map(|_| ())
    }

    /// A scheduled backup a restart cut short runs again, once, about ten minutes later (Node's
    /// `retryInterruptedBackup`): a retry cut short again, one while backups are off or the
    /// license does not include them, or one the schedule comes before, waits for the schedule.
    /// Says when the next backup runs, for the run's error.
    async fn retry_interrupted_backup(
        &self,
        trigger: &str,
        runner_state: Option<&Value>,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<String, sqlx::Error> {
        let is_retry = runner_state.and_then(|state| state.get(SCHEDULED_RETRY_STATE_KEY))
            == Some(&Value::Bool(true));
        let retry_at = now + ChronoDuration::seconds(BACKUP_RETRY_DELAY_SECS);
        let setting = self.load_backup_schedule().await?.filter(|setting| {
            trigger == "scheduled"
                && !is_retry
                && is_backups_active
                && setting.1
                && setting.5.is_none_or(|next| next > retry_at)
        });
        let Some(setting) = setting else {
            return Ok("The next backup runs on the schedule.".to_string());
        };
        sqlx::query(r#"UPDATE "BackupSetting" SET "retryBackupAt" = $2 WHERE _id = $1"#)
            .bind(setting.0)
            .bind(retry_at)
            .execute(&self.pool)
            .await?;
        Ok(format!(
            "It runs again at {} UTC.",
            retry_at.format("%H:%M")
        ))
    }

    /// The scheduled backup, once it is due: queued, and the next one moved on (Node's
    /// `queueScheduledBackup`). It is due at the schedule's time, or at the retry of one a
    /// restart cut short; a run going on does not skip it - it waits behind it - and a backup
    /// already waiting to start stands for it. Nothing happens while backups are off, or while
    /// the license does not include them. Returns the run it queued.
    pub async fn queue_scheduled_backup(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let Some((
            setting_id,
            is_enabled,
            frequency,
            time_of_day,
            day_of_week,
            next_backup_at,
            retry_backup_at,
            includes_clickhouse,
            ..,
        )) = self.load_backup_schedule().await?
        else {
            return Ok(None);
        };
        if !is_enabled {
            // A retry waiting while backups are off is dropped: turning them on starts the
            // schedule from then.
            if retry_backup_at.is_some() {
                sqlx::query(r#"UPDATE "BackupSetting" SET "retryBackupAt" = NULL WHERE _id = $1"#)
                    .bind(setting_id)
                    .execute(&self.pool)
                    .await?;
            }
            return Ok(None);
        }
        if !is_backups_active {
            return Ok(None);
        }
        let next_after_now =
            || compute_next_backup_at(Some(&frequency), Some(&time_of_day), Some(day_of_week), now);
        let Some(next_backup_at) = next_backup_at else {
            sqlx::query(r#"UPDATE "BackupSetting" SET "nextBackupAt" = $2 WHERE _id = $1"#)
                .bind(setting_id)
                .bind(next_after_now())
                .execute(&self.pool)
                .await?;
            return Ok(None);
        };
        let is_schedule_due = next_backup_at <= now;
        let is_retry_due = retry_backup_at.is_some_and(|at| at <= now);
        if !is_schedule_due && !is_retry_due {
            return Ok(None);
        }
        let waiting: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BackupRun"
               WHERE kind = 'backup' AND status = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(BACKUP_STATUS_QUEUED)
        .fetch_one(&self.pool)
        .await?;
        // The schedule moves on, and a retry waiting is done with: this backup is it.
        sqlx::query(
            r#"UPDATE "BackupSetting"
               SET "nextBackupAt" = $2, "retryBackupAt" = NULL
               WHERE _id = $1"#,
        )
        .bind(setting_id)
        .bind(if is_schedule_due {
            next_after_now()
        } else {
            next_backup_at
        })
        .execute(&self.pool)
        .await?;
        if waiting > 0 {
            let message = "Backups: the scheduled backup is due while another backup waits to start; that backup stands for it.";
            tracing::info!("{message}");
            return Ok(None);
        }
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BackupRun"
               (_id, version, kind, trigger, status, "includesPostgres", "includesClickhouse", "runnerState")
               VALUES ($1, 1, 'backup', 'scheduled', $2, true, $3, $4)"#,
        )
        .bind(run_id)
        .bind(BACKUP_STATUS_QUEUED)
        .bind(includes_clickhouse)
        // A retry runs once: cut short again, it waits for the schedule.
        .bind((!is_schedule_due).then(|| serde_json::json!({ "isScheduledRetry": true })))
        .execute(&self.pool)
        .await?;
        Ok(Some(run_id))
    }

    /// The weekly restore drill, once it is due: queued, and the next one moved a week on (Node's
    /// `queueScheduledDrill`). It waits while any run is queued or running, so it follows the
    /// backup made at the same time; nothing happens while drills or backups are off, or while
    /// the license does not include backups, and the next drill's time is forgotten then. A
    /// week with no backup at the destination to restore is skipped. Returns the run it queued.
    pub async fn queue_scheduled_drill(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let Some((
            setting_id,
            is_enabled,
            _frequency,
            time_of_day,
            day_of_week,
            _next_backup_at,
            _retry_backup_at,
            _includes_clickhouse,
            is_drill_enabled,
            next_drill_at,
            destination_type,
        )) = self.load_backup_schedule().await?
        else {
            return Ok(None);
        };
        if !is_drill_enabled || !is_enabled || !is_backups_active {
            if next_drill_at.is_some() {
                sqlx::query(r#"UPDATE "BackupSetting" SET "nextDrillAt" = NULL WHERE _id = $1"#)
                    .bind(setting_id)
                    .execute(&self.pool)
                    .await?;
            }
            return Ok(None);
        }
        let next_after_now = compute_next_drill_at(Some(&time_of_day), Some(day_of_week), now);
        let Some(next_drill_at) = next_drill_at else {
            sqlx::query(r#"UPDATE "BackupSetting" SET "nextDrillAt" = $2 WHERE _id = $1"#)
                .bind(setting_id)
                .bind(next_after_now)
                .execute(&self.pool)
                .await?;
            return Ok(None);
        };
        if next_drill_at > now {
            return Ok(None);
        }
        let busy: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BackupRun"
               WHERE status IN ($1, $2) AND "deletedAt" IS NULL"#,
        )
        .bind(BACKUP_STATUS_QUEUED)
        .bind(BACKUP_STATUS_RUNNING)
        .fetch_one(&self.pool)
        .await?;
        if busy > 0 {
            return Ok(None);
        }
        sqlx::query(r#"UPDATE "BackupSetting" SET "nextDrillAt" = $2 WHERE _id = $1"#)
            .bind(setting_id)
            .bind(next_after_now)
            .execute(&self.pool)
            .await?;
        let backup: Option<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT _id, "includesClickhouse" FROM "BackupRun"
               WHERE kind = 'backup' AND status = $1 AND "deletedAt" IS NULL
                 AND location IS NOT NULL
                 AND ("destinationType" IS NULL OR "destinationType" = $2)
               ORDER BY "startedAt" DESC NULLS LAST, "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(BACKUP_STATUS_SUCCEEDED)
        .bind(&destination_type)
        .fetch_optional(&self.pool)
        .await?;
        let Some((_, includes_clickhouse)) = backup else {
            let message = "Backups: the weekly restore drill is due, and there is no backup at the destination to restore yet; the next drill is in a week.";
            tracing::info!("{message}");
            return Ok(None);
        };
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BackupRun"
               (_id, version, kind, trigger, status, "includesPostgres", "includesClickhouse")
               VALUES ($1, 1, 'drill', 'scheduled', $2, true, $3)"#,
        )
        .bind(run_id)
        .bind(BACKUP_STATUS_QUEUED)
        .bind(includes_clickhouse)
        .execute(&self.pool)
        .await?;
        Ok(Some(run_id))
    }

    /// The oldest queued run, unless one is running, marked running (Node's `claimNextRun` and
    /// the run's start). Queued runs a master admin cancelled are cancelled first, and queued
    /// backups and restore drills the license no longer allows are failed, saying so; how many
    /// were refused is the second answer. A restore never needs the license.
    pub async fn claim_next_backup_run(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<(Option<ClaimedBackupRun>, u64), sqlx::Error> {
        let running: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BackupRun" WHERE status = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(BACKUP_STATUS_RUNNING)
        .fetch_one(&self.pool)
        .await?;
        if running > 0 {
            return Ok((None, 0));
        }
        let cancelled = sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = $1, "finishedAt" = $2, error = $3, "updatedAt" = NOW()
               WHERE status = $4 AND "deletedAt" IS NULL AND "cancelRequestedAt" IS NOT NULL"#,
        )
        .bind(BACKUP_STATUS_CANCELLED)
        .bind(now)
        .bind(BACKUP_CANCELLED_BEFORE_START_MESSAGE)
        .bind(BACKUP_STATUS_QUEUED)
        .execute(&self.pool)
        .await?;
        let unlicensed = sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = $1, "finishedAt" = $2, error = $3, "updatedAt" = NOW()
               WHERE status = $4 AND "deletedAt" IS NULL AND NOT $5
                 AND kind IN ('backup', 'drill')"#,
        )
        .bind(BACKUP_STATUS_FAILED)
        .bind(now)
        .bind(BACKUP_LICENSE_REQUIRED_MESSAGE)
        .bind(BACKUP_STATUS_QUEUED)
        .bind(is_backups_active)
        .execute(&self.pool)
        .await?;
        let refused = cancelled.rows_affected() + unlicensed.rows_affected();
        // A backup's name: when it started, and its id's first eight hex digits.
        let claimed: Option<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
            r#"UPDATE "BackupRun"
               SET status = $1, "startedAt" = $2, "heartbeatAt" = $2,
                   name = CASE WHEN kind = 'backup'
                               THEN $3 || '-' || left(replace(_id::text, '-', ''), 8)
                               ELSE name END,
                   "updatedAt" = NOW()
               WHERE _id = (
                   SELECT _id FROM "BackupRun"
                   WHERE status = $4 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC, _id ASC
                   LIMIT 1
               ) AND status = $4
               RETURNING _id, kind, trigger, "restoredBackupRunId""#,
        )
        .bind(BACKUP_STATUS_RUNNING)
        .bind(now)
        .bind(now.format("%Y%m%dT%H%M%SZ").to_string())
        .bind(BACKUP_STATUS_QUEUED)
        .fetch_optional(&self.pool)
        .await?;
        Ok((
            claimed.map(
                |(run_id, kind, trigger, restored_backup_run_id)| ClaimedBackupRun {
                    id: run_id,
                    kind,
                    trigger,
                    restored_backup_run_id,
                    started_at: now,
                },
            ),
            refused,
        ))
    }

    /// Says the worker running `run_id` is alive (`heartbeatAt`), and answers whether a master
    /// admin asked to cancel it (Node's `BackupRunRecorder` heartbeat and `isCancelRequested`).
    pub async fn keep_backup_run_alive(&self, run_id: Uuid) -> Result<bool, sqlx::Error> {
        let cancel_requested: Option<bool> = sqlx::query_scalar(
            r#"UPDATE "BackupRun" SET "heartbeatAt" = NOW()
               WHERE _id = $1 AND status = $2
               RETURNING "cancelRequestedAt" IS NOT NULL"#,
        )
        .bind(run_id)
        .bind(BACKUP_STATUS_RUNNING)
        .fetch_optional(&self.pool)
        .await?;
        Ok(cancel_requested.unwrap_or(false))
    }

    /// Makes the backup, restore or restore drill a claimed run stands for, and records how it
    /// ended: succeeded, failed (the master admins are told) or - when `cancel` says a master
    /// admin asked - cancelled, with what a backup had written deleted. Fails only when its
    /// row cannot be written.
    pub async fn execute_backup_run(
        &self,
        run: &ClaimedBackupRun,
        env: &EnvSource,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<(), sqlx::Error> {
        let Some(setting) = self.load_backup_setting().await? else {
            return self
                .finish_failed_backup_run(run.id, backups_not_set_up_message(&run.kind))
                .await;
        };
        if run.kind == "backup" {
            sqlx::query(r#"UPDATE "BackupRun" SET "destinationType" = $2 WHERE _id = $1"#)
                .bind(run.id)
                .bind(&setting.destination_type)
                .execute(&self.pool)
                .await?;
        }
        let work = Box::pin(self.run_backup_or_restore(
            run.id,
            &run.kind,
            &run.trigger,
            run.restored_backup_run_id,
            &setting,
            env,
            run.started_at,
        ));
        let outcome = tokio::select! {
            outcome = work => Some(outcome),
            // When nobody can ask any more, the run goes on to its end.
            Ok(_) = cancel.wait_for(|requested| *requested) => None,
        };
        match outcome {
            Some(Ok((location, pg_size, ch_size, manifest))) => {
                sqlx::query(
                    r#"UPDATE "BackupRun"
                       SET status = $2,
                           location = COALESCE($3, location),
                           "postgresSizeInBytes" = COALESCE($4, "postgresSizeInBytes"),
                           "clickhouseSizeInBytes" = COALESCE($5, "clickhouseSizeInBytes"),
                           manifest = COALESCE($6, manifest),
                           "destinationType" = COALESCE("destinationType", $7),
                           "heartbeatAt" = $8,
                           "finishedAt" = $8,
                           error = NULL,
                           "updatedAt" = NOW()
                       WHERE _id = $1"#,
                )
                .bind(run.id)
                .bind(BACKUP_STATUS_SUCCEEDED)
                .bind(location)
                .bind(pg_size)
                .bind(ch_size)
                .bind(manifest)
                .bind(&setting.destination_type)
                .bind(Utc::now())
                .execute(&self.pool)
                .await?;
                Ok(())
            }
            Some(Err(message)) => self.finish_failed_backup_run(run.id, &message).await,
            None => {
                // The tools were stopped with the work; what a backup wrote goes, so the
                // destination only ever holds whole backups.
                let stage = std::env::temp_dir().join(format!("oneuptime-backup-stage-{}", run.id));
                let _ = tokio::fs::remove_dir_all(stage).await;
                let name = format_backup_name(run.started_at, run.id);
                let _ = self.delete_backup_folder(&setting, env, &name).await;
                let message = backup_cancelled_message(&run.kind);
                sqlx::query(
                    r#"UPDATE "BackupRun"
                       SET status = $2, "finishedAt" = $3, "heartbeatAt" = $3, error = $4,
                           "updatedAt" = NOW()
                       WHERE _id = $1"#,
                )
                .bind(run.id)
                .bind(BACKUP_STATUS_CANCELLED)
                .bind(Utc::now())
                .bind(message)
                .execute(&self.pool)
                .await?;
                Ok(())
            }
        }
    }

    async fn finish_failed_backup_run(
        &self,
        run_id: Uuid,
        message: &str,
    ) -> Result<(), sqlx::Error> {
        let finished = Utc::now();
        sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = $2, "heartbeatAt" = $3, "finishedAt" = $3, error = $4,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(run_id)
        .bind(BACKUP_STATUS_FAILED)
        .bind(finished)
        .bind(message)
        .execute(&self.pool)
        .await?;
        self.notify_backup_failure(run_id, message).await;
        Ok(())
    }

    /// Dispatches a custom notification channel payload with SSRF validation,
    /// DNS pinning, and redirects disabled, then updates `"deliveryHealth"` in PG.
    pub async fn dispatch_custom_channel(
        &self,
        channel_id: Uuid,
        event_type: &str,
        payload: &serde_json::Value,
        now: DateTime<Utc>,
    ) -> Result<(bool, Option<u16>, String), sqlx::Error> {
        let row: Option<(String, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT name, "webhookUrl", "isEnabled"
               FROM "CustomNotificationChannel"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((name, webhook_url, is_enabled)) = row else {
            return Ok((
                false,
                None,
                "Custom notification channel not found".to_string(),
            ));
        };
        if !is_enabled {
            return Ok((false, None, format!("Channel '{name}' is disabled")));
        }
        let policy = self.ssrf_policy.read().clone();
        // The address is kept encrypted at rest; one that cannot be read is refused as an address.
        let (secret, previous_secret) = self.encryption_secrets();
        let webhook_url = webhook_url.map(|stored| {
            ou_crypto::read_stored_value(&stored, &secret, previous_secret.as_deref())
                .unwrap_or(stored)
        });
        let (ok, status_code, message) = match webhook_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            Some(url) => {
                let body = serde_json::json!({
                    "channelId": channel_id.to_string(),
                    "eventType": event_type,
                    "payload": payload,
                });
                deliver_custom_channel_webhook(&policy, url, &body).await
            }
            None => (true, Some(200), "Delivered".to_string()),
        };
        let health = serde_json::json!({
            "lastAttemptAt": now,
            "ok": ok,
            "statusCode": status_code,
            "message": message,
        });
        sqlx::query(
            r#"UPDATE "CustomNotificationChannel"
               SET "deliveryHealth" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(channel_id)
        .bind(health)
        .execute(&self.pool)
        .await?;
        Ok((ok, status_code, message))
    }

    /// Reads live PostgreSQL activity for `GET /admin/health/postgres-activity`
    /// (`ee/Server/AdminHealth/HealthDashboards.ts`: `getPostgresActivity`):
    /// running queries, lock blocking pairs, `pg_stat_statements` (when installed),
    /// and vacuum progress. Statement text is truncated in SQL to
    /// [`ACTIVITY_QUERY_TEXT_LENGTH`] characters and this probe's own backend is
    /// excluded via `a.pid <> pg_backend_pid()`.
    pub async fn postgres_activity_snapshot(&self) -> serde_json::Value {
        if sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .is_err()
        {
            return serde_json::json!({
                "connected": false,
                "activeQueries": [],
                "blockedSessions": [],
                "statementsAvailable": false,
                "topStatements": [],
                "vacuumProgress": [],
            });
        }

        let active_rows: Vec<PgActiveQueryRow> = sqlx::query_as(
            r#"SELECT
                 a.pid,
                 a.usename::text AS username,
                 a.application_name,
                 host(a.client_addr) AS client_addr,
                 a.state,
                 a.wait_event_type,
                 a.wait_event,
                 ROUND(EXTRACT(EPOCH FROM (now() - a.query_start)))::bigint AS query_age_seconds,
                 ROUND(EXTRACT(EPOCH FROM (now() - a.xact_start)))::bigint AS transaction_age_seconds,
                 LEFT(a.query, $1) AS query
               FROM pg_stat_activity a
               WHERE a.backend_type = 'client backend'
                 AND a.state IS NOT NULL
                 AND a.state <> 'idle'
                 AND a.pid <> pg_backend_pid()
               ORDER BY a.query_start ASC NULLS LAST
               LIMIT 20"#,
        )
        .bind(ACTIVITY_QUERY_TEXT_LENGTH)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let active_queries: Vec<serde_json::Value> = active_rows
            .into_iter()
            .map(format_pg_active_query)
            .collect();

        let blocked_rows: Vec<PgBlockedSessionRow> = sqlx::query_as(
            r#"SELECT
                 blocked.pid AS blocked_pid,
                 blocked.usename::text AS blocked_user,
                 ROUND(EXTRACT(EPOCH FROM (now() - blocked.query_start)))::bigint AS blocked_for_seconds,
                 LEFT(blocked.query, $1) AS blocked_query,
                 blocker.pid AS blocking_pid,
                 blocker.usename::text AS blocking_user,
                 blocker.state AS blocking_state,
                 LEFT(blocker.query, $1) AS blocking_query
               FROM pg_stat_activity blocked
               JOIN LATERAL unnest(pg_blocking_pids(blocked.pid)) AS b(pid) ON true
               JOIN pg_stat_activity blocker ON blocker.pid = b.pid
               ORDER BY blocked_for_seconds DESC NULLS LAST
               LIMIT 10"#,
        )
        .bind(ACTIVITY_QUERY_TEXT_LENGTH)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let blocked_sessions: Vec<serde_json::Value> = blocked_rows
            .into_iter()
            .map(format_pg_blocked_session)
            .collect();

        let statements_res: Result<Vec<PgTopStatementRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT
                 LEFT(s.query, $1) AS query,
                 s.calls,
                 ROUND(s.total_exec_time::numeric)::bigint AS total_ms,
                 ROUND(s.mean_exec_time::numeric, 2)::double precision AS mean_ms,
                 ROUND(s.max_exec_time::numeric)::bigint AS max_ms,
                 s.rows,
                 CASE WHEN (s.shared_blks_hit + s.shared_blks_read) > 0
                      THEN ROUND(s.shared_blks_hit::numeric / (s.shared_blks_hit + s.shared_blks_read) * 100, 1)::double precision
                      ELSE NULL END AS cache_hit_ratio
               FROM pg_stat_statements s
               JOIN pg_database d ON d.oid = s.dbid
               WHERE d.datname = current_database()
               ORDER BY s.total_exec_time DESC
               LIMIT 10"#,
        )
        .bind(ACTIVITY_QUERY_TEXT_LENGTH)
        .fetch_all(&self.pool)
        .await;
        let (statements_available, top_statements) = map_pg_statements_result(statements_res);

        let vacuum_rows: Vec<PgVacuumProgressRow> = sqlx::query_as(
            r#"SELECT
                 p.pid,
                 c.relname::text AS table_name,
                 p.phase,
                 p.heap_blks_total,
                 p.heap_blks_scanned,
                 CASE WHEN p.heap_blks_total > 0
                      THEN ROUND(p.heap_blks_scanned::numeric / p.heap_blks_total * 100, 1)::double precision
                      ELSE NULL END AS percent_scanned
               FROM pg_stat_progress_vacuum p
               LEFT JOIN pg_class c ON c.oid = p.relid
               WHERE p.datname = current_database()"#,
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let vacuum_progress: Vec<serde_json::Value> = vacuum_rows
            .into_iter()
            .map(format_pg_vacuum_progress)
            .collect();

        serde_json::json!({
            "connected": true,
            "activeQueries": active_queries,
            "blockedSessions": blocked_sessions,
            "statementsAvailable": statements_available,
            "topStatements": top_statements,
            "vacuumProgress": vacuum_progress,
        })
    }

    /// The instance's Valkey, when its cache is one.
    pub fn valkey(&self) -> Option<&ValkeyCacheBackend> {
        self.cache.as_deref().and_then(|cache| cache.as_valkey())
    }

    /// The ClickHouse cluster OneUptime's tables are spread over
    /// (`CLICKHOUSE_CLUSTER_NAME`, `oneuptime` when it names none).
    pub fn clickhouse_cluster_name(&self) -> String {
        let named = self
            .backup_env
            .read()
            .get_non_empty("CLICKHOUSE_CLUSTER_NAME");
        named.unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string())
    }
}

/// Shared PostgreSQL/ClickHouse-backed state for all Enterprise Governance & AdminHealth routers.
pub struct PgGovernanceApiState {
    /// Whether SaaS billing mode is enabled.
    pub is_billing_enabled: bool,
    /// Enterprise license provider.
    pub license: Arc<LicenseProvider>,
    /// Internal cluster secret verified on `/notification/custom-channel/send`.
    pub internal_service_secret: String,
    /// PostgreSQL/ClickHouse governance store.
    pub store: Arc<PgGovernanceStore>,
}

impl fmt::Debug for PgGovernanceApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgGovernanceApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

/// Builds the PostgreSQL-backed WhiteLabel router (`/branding/*`).
pub fn build_pg_white_label_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/branding/settings",
            get(pg_branding_get_settings).put(pg_branding_put_settings),
        )
        .route("/branding/logo", get(pg_branding_get_logo))
        .route("/branding/dark-logo", get(pg_branding_get_dark_logo))
        .route("/branding/favicon", get(pg_branding_get_favicon))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL/ClickHouse-backed AuditLogExport router (`/audit-log-export/*`).
pub fn build_pg_audit_export_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/audit-log-export/test", post(pg_audit_export_project_test))
        .route(
            "/audit-log-export/entries-lost-at",
            post(pg_audit_export_project_lost_at),
        )
        .route(
            "/audit-log-export/instance/test",
            post(pg_audit_export_instance_test),
        )
        .route(
            "/audit-log-export/instance/entries-lost-at",
            post(pg_audit_export_instance_lost_at),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed TeamCompliance router (`/team/compliance-status/{team_id}`).
pub fn build_pg_team_compliance_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/team/compliance-status/{team_id}",
            get(pg_team_compliance_status),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed SessionLength preview router (`/session-length/preview`).
pub fn build_pg_session_length_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/session-length/preview", post(pg_session_length_preview))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed HelpAndSupport router (`/global-config/help-and-support*`).
pub fn build_pg_help_and_support_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/global-config/help-and-support/links",
            get(pg_help_and_support_links),
        )
        .route(
            "/global-config/help-and-support",
            get(pg_help_and_support_get).post(pg_help_and_support_post),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed Backup router (`/backup/*`).
pub fn build_pg_backup_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/backup/overview", get(pg_backup_overview))
        .route("/backup/test", post(pg_backup_test))
        .route("/backup/run-now", post(pg_backup_run_now))
        .route("/backup/restore-preview", post(pg_backup_restore_preview))
        .route("/backup/restore", post(pg_backup_restore))
        .route("/backup/cancel", post(pg_backup_cancel))
        .route("/backup/delete", post(pg_backup_delete))
        .route("/backup/find", post(pg_backup_find))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed CustomNotificationChannels router
/// (`/notification/custom-channel/send` + `/custom-channel/send`).
pub fn build_pg_custom_channel_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/notification/custom-channel/send",
            post(pg_custom_channel_send),
        )
        .route("/custom-channel/send", post(pg_custom_channel_send))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the live PostgreSQL/ClickHouse/Valkey-backed AdminHealth router
/// (mounted under `/api/admin/health`).
pub fn build_pg_admin_health_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/overview", get(pg_admin_health_overview))
        .route("/queues", get(pg_admin_health_queues))
        .route("/redis", get(pg_admin_health_redis))
        .route(
            "/queues/{queue_name}/failed-jobs",
            get(pg_admin_health_failed_jobs),
        )
        .route("/clickhouse-cluster", get(pg_admin_health_ch_cluster))
        .route(
            "/clickhouse-telemetry-ingestion",
            get(pg_admin_health_ch_ingestion),
        )
        .route(
            "/clickhouse-telemetry-ingestion-by-project",
            get(pg_admin_health_ch_ingestion_by_project),
        )
        .route("/postgres-cluster", get(pg_admin_health_pg_cluster))
        .route("/postgres-activity", get(pg_admin_health_pg_activity))
        .route("/query/{engine}", post(pg_admin_health_query))
        .with_state(state);
    with_callers(router, auth)
}

fn gov_db_error(err: sqlx::Error) -> Response {
    tracing::error!(%err, "Governance PostgreSQL query failed");
    thrown(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Database error while processing governance request",
    )
}

async fn pg_stealth_branding_allowed(state: &PgGovernanceApiState) -> bool {
    state
        .license
        .is_white_label_allowed(state.is_billing_enabled, Utc::now())
        .await
}

async fn pg_branding_get_settings(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !pg_stealth_branding_allowed(&state).await {
        return Ok(stealth_not_found());
    }
    caller.master_admin().await?;
    let cfg = state.store.load_branding().await.map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(to_white_label_settings_response(&cfg))).into_response())
}

async fn pg_branding_put_settings(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: axum::body::Bytes,
) -> Result<Response, Response> {
    if !pg_stealth_branding_allowed(&state).await {
        return Ok(stealth_not_found());
    }
    caller.master_admin().await?;
    let current = state.store.load_branding().await.map_err(gov_db_error)?;
    let validated = match apply_white_label_update(&current, &raw_body, Utc::now()) {
        Ok(next) => next,
        Err(msg) => return Ok(thrown(StatusCode::BAD_REQUEST, &msg)),
    };
    state
        .store
        .save_branding(&validated)
        .await
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(to_white_label_settings_response(&validated)),
    )
        .into_response())
}

async fn pg_serve_branding_image<F>(
    state: &PgGovernanceApiState,
    selector: F,
    kind: BrandingImageKind,
    allow_ico: bool,
) -> Response
where
    F: FnOnce(&BrandingSettings) -> Option<String>,
{
    if !pg_stealth_branding_allowed(state).await {
        return stealth_not_found();
    }
    let Ok(settings) = state.store.load_branding().await else {
        return stealth_not_found();
    };
    let Some(data_url) = selector(&settings) else {
        return stealth_not_found();
    };
    let Ok(img) = validate_branding_image_data_url(&data_url, allow_ico) else {
        return stealth_not_found();
    };
    let filename = format!("{}.{}", kind.file_stem(), image_extension(img.kind));
    let disposition = format!(
        "{}; filename=\"{filename}\"",
        img.kind.content_disposition()
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(img.kind.mime_type()),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(BRANDING_IMAGE_CSP),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    headers.extend(
        HeaderValue::from_str(&disposition)
            .ok()
            .map(|val| (header::CONTENT_DISPOSITION, val)),
    );
    (StatusCode::OK, headers, img.bytes).into_response()
}

async fn pg_branding_get_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.logo_data_url.clone(),
        BrandingImageKind::Logo,
        false,
    )
    .await
}

async fn pg_branding_get_dark_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.dark_logo_data_url.clone(),
        BrandingImageKind::DarkLogo,
        false,
    )
    .await
}

async fn pg_branding_get_favicon(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(
        &state,
        |b| b.favicon_data_url.clone(),
        BrandingImageKind::Favicon,
        true,
    )
    .await
}

async fn run_audit_export_test_request(
    state: &PgGovernanceApiState,
    scope_project_id: Option<Uuid>,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let body: Value = if raw_body.is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_slice(raw_body)
            .map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid JSON body"))?
    };
    let (enc_secret, prev_secret) = state.store.encryption_secrets();
    let (dest_type, config, secrets, schema_version) = if let Some(export_id) = body["exportId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    {
        type StoredExport = (Option<Uuid>, String, Option<Value>, Option<String>, i32);
        let stored: Option<StoredExport> = sqlx::query_as(
            r#"SELECT "projectId", "destinationType", config, secrets, "schemaVersion"
               FROM "AuditLogExport"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(export_id)
        .fetch_optional(&state.store.pool)
        .await
        .map_err(gov_db_error)?;
        let Some((row_pid, row_type, row_cfg, row_sec, row_ver)) = stored else {
            return Ok(thrown(
                StatusCode::BAD_REQUEST,
                "Audit log export not found",
            ));
        };
        if row_pid != scope_project_id {
            return Ok(thrown(
                StatusCode::UNPROCESSABLE_ENTITY,
                NOT_YOUR_PROJECTS_DATA,
            ));
        }
        let mut cfg = row_cfg
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if let Some(patch_cfg) = body["config"].as_object() {
            for (k, v) in patch_cfg {
                cfg.insert(k.clone(), v.clone());
            }
        }
        let stored_sec =
            decrypt_json_secrets(row_sec.as_deref(), &enc_secret, prev_secret.as_deref())
                .map_err(bad_request_str)?;
        let merged_sec = merge_secret_overrides(&stored_sec, body["secrets"].as_object());
        let ver = body["schemaVersion"]
            .as_u64()
            .map(|n| u8::try_from(n.clamp(1, 3)).unwrap_or(3))
            .unwrap_or_else(|| u8::try_from(row_ver.clamp(1, 3)).unwrap_or(1));
        (row_type, cfg, merged_sec, ver)
    } else {
        let Some(dest_type) = body["destinationType"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(thrown(
                StatusCode::BAD_REQUEST,
                "Provide `exportId` or `destinationType` with destination configuration to test.",
            ));
        };
        let cfg = body["config"].as_object().cloned().unwrap_or_default();
        let sec = body["secrets"].as_object().cloned().unwrap_or_default();
        let ver = body["schemaVersion"]
            .as_u64()
            .map(|n| u8::try_from(n.clamp(1, 3)).unwrap_or(3))
            .unwrap_or(3);
        (dest_type.to_string(), cfg, sec, ver)
    };

    let now = Utc::now();
    let test_record = build_test_export_record(scope_project_id, schema_version, now);
    let ssrf_policy = state.store.ssrf_policy.read().clone();
    match deliver_audit_export_batch(
        &dest_type,
        &config,
        &secrets,
        "audit-export-test",
        &[test_record],
        &ssrf_policy,
        true,
        now,
    )
    .await
    {
        Ok(receipt) => Ok((
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "isSuccessful": true,
                "message": receipt.message,
                "location": receipt.location,
            })),
        )
            .into_response()),
        Err(err) => Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "isSuccessful": false,
                "message": err.message,
                "error": err.message,
            })),
        )
            .into_response()),
    }
}

fn parse_project_uuid(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw).map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid project ID"))
}

async fn pg_audit_export_project_test(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let session = caller.signed_in().await?;
    let project_id_str = session.assert_authenticated_project_member()?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let project_id = parse_project_uuid(project_id_str)?;
    run_audit_export_test_request(&state, Some(project_id), &raw_body).await
}

async fn pg_audit_export_project_lost_at(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.signed_in().await?;
    let project_id = session.assert_authenticated_project_member()?;
    if !state
        .license
        .is_feature_active(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let oldest = state
        .store
        .oldest_audit_retention_date(Uuid::parse_str(project_id).ok())
        .await;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "entriesLostAt": oldest })),
    )
        .into_response())
}

async fn pg_audit_export_instance_test(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    run_audit_export_test_request(&state, None, &raw_body).await
}

async fn pg_audit_export_instance_lost_at(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let oldest = state.store.oldest_audit_retention_date(None).await;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "entriesLostAt": oldest })),
    )
        .into_response())
}

async fn pg_team_compliance_status(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(team_id_raw): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.session().await?;
    let caller_project_id = session.assert_authenticated_project_member()?;
    let Some(team_id) = Uuid::try_parse(&team_id_raw)
        .ok()
        .filter(|_| team_id_raw.len() == 36)
    else {
        let refused = refused_value(&team_id_raw);
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            &format!("Invalid ID format: \"{refused}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."),
        ));
    };
    let project_id = Uuid::parse_str(caller_project_id).unwrap_or_default();
    let custom_channels_active = state
        .license
        .is_feature_active(EnterpriseFeature::CustomNotificationChannels, Utc::now())
        .await;
    let Some(status) = state
        .store
        .evaluate_team_compliance(team_id, project_id, custom_channels_active)
        .await
        .map_err(gov_db_error)?
    else {
        return Ok(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_YOUR_PROJECTS_DATA,
        ));
    };
    Ok((StatusCode::OK, Json(status)).into_response())
}

async fn pg_session_length_preview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let (caller_id, caller_session_id) = caller.master_admin_with_session().await?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::SessionLength, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let lengths = parse_session_length_preview(&raw_body)
        .map_err(|problem| thrown(StatusCode::BAD_REQUEST, problem))?;
    let session_uuid = caller_session_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let user_uuid = Uuid::parse_str(&caller_id).ok();
    let (people_signed_out, includes_you) = state
        .store
        .preview_session_length_with_lengths(&lengths, session_uuid, user_uuid)
        .await
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "peopleSignedOut": people_signed_out,
            "includesYou": includes_you
        })),
    )
        .into_response())
}

async fn pg_is_product_renamed(state: &PgGovernanceApiState) -> bool {
    if !pg_stealth_branding_allowed(state).await {
        return false;
    }
    state
        .store
        .load_branding()
        .await
        .ok()
        .and_then(|branding| branding.product_name)
        .as_deref()
        .map(str::trim)
        .is_some_and(|name| !name.is_empty() && name != "OneUptime")
}

async fn pg_help_and_support_links(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.session().await?;
    session.assert_authenticated_user(HELP_LINKS_NEED_A_PERSON)?;
    if !state
        .license
        .is_feature_active(EnterpriseFeature::HelpAndSupport, Utc::now())
        .await
    {
        return Ok((StatusCode::OK, Json(serde_json::json!({}))).into_response());
    }
    let stored = state
        .store
        .load_help_and_support()
        .await
        .map_err(gov_db_error)?;
    let cfg = read_help_and_support_settings(stored.as_ref());
    Ok((
        StatusCode::OK,
        Json(to_help_and_support_json(
            &cfg,
            &HELP_AND_SUPPORT_LINKS_ITEMS,
        )),
    )
        .into_response())
}

async fn pg_help_and_support_get(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_or_master_api_key().await?;
    let is_renamed = pg_is_product_renamed(&state).await;
    let answer = state
        .store
        .build_help_and_support_answer(state.is_billing_enabled, is_renamed)
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

async fn pg_help_and_support_post(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::HelpAndSupport, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let change = match read_help_item_change(&body) {
        Ok(change) => change,
        Err(problem) => return Ok(thrown(StatusCode::BAD_REQUEST, problem)),
    };
    let stored = state
        .store
        .load_help_and_support_fresh()
        .await
        .map_err(gov_db_error)?;
    let merged = apply_help_item_change(stored.as_ref(), &change);
    state
        .store
        .save_help_and_support(&merged)
        .await
        .map_err(gov_db_error)?;
    let is_renamed = pg_is_product_renamed(&state).await;
    let answer = state
        .store
        .build_help_and_support_answer(state.is_billing_enabled, is_renamed)
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

async fn pg_backup_overview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let runs = state.store.list_backup_runs().await.map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "runs": runs, "count": runs.len() })),
    )
        .into_response())
}

async fn pg_backup_run_now(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.master_admin_session().await?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::Backups, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let uid = session.user_id().and_then(|id| Uuid::parse_str(id).ok());
    let run = state
        .store
        .create_backup_run("backup", "manual", uid, Utc::now())
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(run)).into_response())
}

fn bad_request_str(msg: String) -> Response {
    thrown(StatusCode::BAD_REQUEST, &msg)
}

fn parse_backup_run_id(body: &serde_json::Value) -> Result<Uuid, Response> {
    body["backupRunId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| thrown(StatusCode::BAD_REQUEST, "A valid `backupRunId` is required"))
}

async fn pg_backup_test(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::Backups, Utc::now())
        .await
    {
        return Ok(license_required_response());
    }
    let env = state.store.backup_env();
    let stored = state.store.load_backup_setting_record().await;
    let dest_type = body["destinationType"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| stored.destination_type.clone());
    let mut config = stored.config.clone();
    if let Some(patch_cfg) = body["config"].as_object() {
        for (k, v) in patch_cfg {
            config.insert(k.clone(), v.clone());
        }
    }
    let (enc_secret, prev_secret) = state.store.encryption_secrets();
    let stored_secrets = decrypt_json_secrets(
        stored.secrets_raw.as_deref(),
        &enc_secret,
        prev_secret.as_deref(),
    )
    .map_err(bad_request_str)?;
    let merged_secrets = merge_secret_overrides(&stored_secrets, body["secrets"].as_object());
    let backend = build_backup_storage_backend(&dest_type, &config, &merged_secrets, &env)
        .map_err(bad_request_str)?;
    let storage_location = backend.test_access().await.map_err(bad_request_str)?;
    let (tool, _, server_major, _) = state
        .store
        .select_postgres_tools(&env)
        .await
        .map_err(bad_request_str)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "isSuccessful": true,
            "destinationType": dest_type,
            "storagePath": storage_location,
            "postgresMajor": server_major,
            "toolVersion": tool.version,
            "pgDump": tool.pg_dump.to_string_lossy(),
            "pgRestore": tool.pg_restore.to_string_lossy(),
        })),
    )
        .into_response())
}

async fn pg_backup_restore_preview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let run_id = parse_backup_run_id(&body)?;
    type PreviewRow = (String, Option<String>, Option<serde_json::Value>);
    let row: Option<PreviewRow> = sqlx::query_as(
        r#"SELECT kind, location, manifest FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some((kind, location, manifest)) = row else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Backup run not found"));
    };
    if kind != "backup" {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Only a backup run can be restored",
        ));
    }
    let env = state.store.backup_env();
    let setting = state.store.load_backup_setting_record().await;
    let loc_str = location.unwrap_or_default();
    let staging_dir =
        std::env::temp_dir().join(format!("oneuptime-preview-stage-{}", Uuid::new_v4()));
    let preview_res = async {
        let local_dump = state
            .store
            .resolve_dump_to_local_file(&loc_str, manifest.as_ref(), &setting, &env, &staging_dir)
            .await?;
        let size_in_bytes = std::fs::metadata(&local_dump).map_or(0, |m| m.len());
        let (tool, tool_env, _, _) = state.store.select_postgres_tools(&env).await?;
        let toc_entries = verify_pg_dump_toc(&tool.pg_restore, &local_dump, &tool_env).await?;
        Ok::<Value, String>(serde_json::json!({
            "ok": true,
            "backupRunId": run_id.to_string(),
            "location": loc_str,
            "sizeInBytes": size_in_bytes,
            "tocEntries": toc_entries,
            "toolVersion": tool.version,
            "manifest": manifest,
            "problems": [],
        }))
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&staging_dir).await;
    let payload = preview_res.map_err(bad_request_str)?;
    Ok((StatusCode::OK, Json(payload)).into_response())
}

async fn pg_backup_restore(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let session = caller.master_admin_session().await?;
    let source_id = parse_backup_run_id(&body)?;
    let confirmation = body["confirmation"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if confirmation != RESTORE_CONFIRMATION_WORD {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Type restore to confirm the restore.",
        ));
    }
    let row: Option<(String, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT kind, location, manifest FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(source_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some((kind, location, src_manifest)) = row else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Backup run not found"));
    };
    if kind != "backup" {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Only a backup run can be restored",
        ));
    }
    let env = state.store.backup_env();
    let setting = state.store.load_backup_setting_record().await;
    let artifact_loc = location.unwrap_or_default();
    let now = Utc::now();
    let restore_id = Uuid::new_v4();
    let uid = session.user_id().and_then(|id| Uuid::parse_str(id).ok());
    sqlx::query(
        r#"INSERT INTO "BackupRun"
           (_id, version, kind, trigger, status, location, "restoredBackupRunId", "startedAt", "heartbeatAt", "createdByUserId")
           VALUES ($1, 1, 'restore', 'manual', $2, $3, $4, $5, $5, $6)"#,
    )
    .bind(restore_id)
    .bind(BACKUP_STATUS_RUNNING)
    .bind(&artifact_loc)
    .bind(source_id)
    .bind(now)
    .bind(uid)
    .execute(&state.store.pool)
    .await
    .map_err(gov_db_error)?;

    let finished = Utc::now();
    match state
        .store
        .execute_backup_restore(&artifact_loc, src_manifest.as_ref(), &setting, &env)
        .await
    {
        Ok((_, _, manifest)) => {
            sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = $2, manifest = $3, "heartbeatAt" = $4, "finishedAt" = $4, error = NULL, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(restore_id)
            .bind(BACKUP_STATUS_SUCCEEDED)
            .bind(manifest)
            .bind(finished)
            .execute(&state.store.pool)
            .await
            .map_err(gov_db_error)?;
            Ok((
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "backupRunId": restore_id.to_string(),
                    "restoredBackupRunId": source_id.to_string(),
                    "status": BACKUP_STATUS_SUCCEEDED,
                })),
            )
                .into_response())
        }
        Err(err) => {
            sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = $2, "heartbeatAt" = $3, "finishedAt" = $3, error = $4, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(restore_id)
            .bind(BACKUP_STATUS_FAILED)
            .bind(finished)
            .bind(&err)
            .execute(&state.store.pool)
            .await
            .map_err(gov_db_error)?;
            Ok(thrown(StatusCode::BAD_REQUEST, &err))
        }
    }
}

async fn pg_backup_cancel(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let run_id = parse_backup_run_id(&body)?;
    let row: Option<(String, String)> = sqlx::query_as(
        r#"SELECT status, kind FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some((status, kind)) = row else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Backup run not found"));
    };
    if !matches!(status.as_str(), "queued" | "running") {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Backup run has already finished",
        ));
    }
    let now = Utc::now();
    if status == "queued" {
        let cancelled = sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = $2,
                   "cancelRequestedAt" = $3,
                   "finishedAt" = $3,
                   error = $4,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND status = 'queued'"#,
        )
        .bind(run_id)
        .bind(BACKUP_STATUS_CANCELLED)
        .bind(now)
        .bind(BACKUP_CANCELLED_BEFORE_START_MESSAGE)
        .execute(&state.store.pool)
        .await
        .map_err(gov_db_error)?;
        if cancelled.rows_affected() > 0 {
            return Ok((
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "backupRunId": run_id.to_string(),
                    "status": BACKUP_STATUS_CANCELLED,
                    "isCancelled": true,
                })),
            )
                .into_response());
        }
    }
    // A restore writes into the live database from its first step on: stopping it would leave
    // the data half restored.
    if kind == "restore" {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "This restore is already replacing the data, and stopping now would leave it half done. It finishes on its own.",
        ));
    }
    // A running backup or drill is asked to stop: the worker running it stops it within
    // seconds, deletes what it wrote, and records it cancelled.
    sqlx::query(
        r#"UPDATE "BackupRun"
           SET "cancelRequestedAt" = COALESCE("cancelRequestedAt", $2), "updatedAt" = NOW()
           WHERE _id = $1"#,
    )
    .bind(run_id)
    .bind(now)
    .execute(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "backupRunId": run_id.to_string(),
            "status": BACKUP_STATUS_RUNNING,
            "isCancelled": false,
            "isCancelRequested": true,
        })),
    )
        .into_response())
}

async fn pg_backup_delete(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let run_id = parse_backup_run_id(&body)?;
    let row: Option<(String, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT status, location, manifest FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some((status, location, manifest)) = row else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Backup run not found"));
    };
    if matches!(status.as_str(), "queued" | "scheduled" | "running") {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Backup run is still active. Cancel it first.",
        ));
    }
    let mut artifact_deleted = false;
    if let Some(loc) = location.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let env = state.store.backup_env();
        let setting = state.store.load_backup_setting_record().await;
        if setting.destination_type == "local"
            && !loc.starts_with("s3://")
            && !loc.starts_with("azure://")
        {
            let base_dir = resolve_backup_storage_dir(
                setting.config.get("path").and_then(Value::as_str),
                &env,
            )
            .map_err(bad_request_str)?;
            if Path::new(loc).exists() {
                let safe_path =
                    verify_safe_artifact_path(loc, &base_dir).map_err(bad_request_str)?;
                std::fs::remove_file(&safe_path)
                    .map_err(gov_err_str)
                    .map_err(bad_request_str)?;
                // Also remove sibling manifest.json if stored in a backup folder.
                let _ = safe_path
                    .parent()
                    .map(|parent| parent.join(BACKUP_MANIFEST_FILE_NAME))
                    .filter(|p| p.is_file())
                    .map(std::fs::remove_file);
                artifact_deleted = true;
            }
        } else {
            let (backend, _) = state
                .store
                .build_storage_for_setting(&setting, &env)
                .map_err(bad_request_str)?;
            let prefix = extract_folder_prefix_from_location(
                loc,
                manifest.as_ref(),
                backend.folder_prefix(),
            );
            let removed = backend
                .delete_prefix(&prefix)
                .await
                .map_err(bad_request_str)?;
            artifact_deleted = removed > 0;
        }
    }
    let now = Utc::now();
    sqlx::query(r#"UPDATE "BackupRun" SET "deletedAt" = $2, "updatedAt" = NOW() WHERE _id = $1"#)
        .bind(run_id)
        .bind(now)
        .execute(&state.store.pool)
        .await
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "backupRunId": run_id.to_string(),
            "deleted": true,
            "artifactDeleted": artifact_deleted,
        })),
    )
        .into_response())
}

async fn discover_offsite_backups(
    store: &PgGovernanceStore,
    setting: &PgBackupSettingRecord,
    env: &EnvSource,
    existing_ids: &BTreeSet<String>,
) -> Vec<Value> {
    let Ok((backend, _)) = store.build_storage_for_setting(setting, env) else {
        return Vec::new();
    };
    let Ok(keys) = backend.list_prefix(backend.folder_prefix()).await else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for key in keys
        .into_iter()
        .filter(|k| k.ends_with(BACKUP_MANIFEST_FILE_NAME))
    {
        let Ok(bytes) = backend.get_bytes(&key).await else {
            continue;
        };
        let Ok(manifest) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let bid = manifest["backupId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if bid.is_empty() || existing_ids.contains(&bid) {
            continue;
        }
        let dump_key = key.replace(BACKUP_MANIFEST_FILE_NAME, BACKUP_POSTGRES_FILE_NAME);
        found.push(serde_json::json!({
            "id": bid,
            "kind": "backup",
            "trigger": "found-at-destination",
            "status": BACKUP_STATUS_SUCCEEDED,
            "location": backend.display_location(&dump_key),
            "postgresSizeInBytes": manifest["postgres"]["sizeInBytes"],
            "startedAt": manifest["startedAt"],
            "finishedAt": manifest["finishedAt"],
            "manifest": manifest,
        }));
    }
    found
}

async fn pg_backup_find(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let mut runs = state.store.list_backup_runs().await.map_err(gov_db_error)?;
    // Also discover any off-site manifests not yet tracked in this DB (disaster recovery!).
    let env = state.store.backup_env();
    let setting = state.store.load_backup_setting_record().await;
    if setting.destination_type != "local" {
        let existing_ids: BTreeSet<String> = runs
            .iter()
            .filter_map(|r| r["id"].as_str().map(str::to_string))
            .collect();
        runs.extend(discover_offsite_backups(&state.store, &setting, &env, &existing_ids).await);
    }
    Ok((StatusCode::OK, Json(serde_json::json!({ "backups": runs }))).into_response())
}

async fn pg_custom_channel_send(
    State(state): State<Arc<PgGovernanceApiState>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let Ok(expected) = encode_cluster_key_header_value(&state.internal_service_secret) else {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    };
    let presented = headers
        .get(CLUSTER_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ok = bool::from(
        Sha256::digest(presented.as_bytes())
            .as_slice()
            .ct_eq(Sha256::digest(expected.as_bytes()).as_slice()),
    );
    if !ok {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let Some(channel_id) = body["customNotificationChannelId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "`customNotificationChannelId` is required",
        ));
    };
    let Some(event_type) = body["eventType"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "`eventType` is required"));
    };
    let (delivered, status_code, message) = state
        .store
        .dispatch_custom_channel(channel_id, event_type, &body["payload"], Utc::now())
        .await
        .map_err(gov_db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": delivered,
            "statusCode": status_code,
            "message": message,
        })),
    )
        .into_response())
}

async fn pg_require_admin_health(
    state: &PgGovernanceApiState,
    caller: &Caller,
) -> Result<(), Response> {
    caller.master_admin_or_master_api_key().await?;
    pg_require_instance_health(state).await
}

async fn pg_require_instance_health(state: &PgGovernanceApiState) -> Result<(), Response> {
    if !state
        .license
        .is_feature_active(EnterpriseFeature::InstanceHealth, Utc::now())
        .await
    {
        return Err(license_required_response());
    }
    Ok(())
}

/// `GET /overview` (`getHealthSummary`): PostgreSQL, ClickHouse and Valkey
/// as they answer, and the background queues rolled up.
async fn pg_admin_health_overview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let (postgres, clickhouse, valkey, queues) = tokio::join!(
        admin_health::postgres_stats(&store.pool),
        admin_health_clickhouse::clickhouse_connected(&store.clickhouse),
        admin_health::valkey_stats(store.valkey()),
        admin_health::queue_stats(&store.pool, Utc::now()),
    );
    let summary = admin_health::health_summary(&postgres, clickhouse, &valkey, &queues);
    Ok(Json(serde_json::json!({ "summary": summary })).into_response())
}

/// `GET /queues` (`getQueueStats`): every queue's jobs, workers and failures.
async fn pg_admin_health_queues(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let queues = admin_health::queue_stats(&state.store.pool, Utc::now()).await;
    Ok(Json(serde_json::json!({ "queues": queues })).into_response())
}

/// `GET /redis` (`getRedisStats`): Valkey's memory, clients and persistence.
async fn pg_admin_health_redis(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    Ok(Json(admin_health::valkey_stats(state.store.valkey()).await).into_response())
}

/// `GET /queues/{queue}/failed-jobs`: one queue's counts and its latest jobs
/// that ran out of attempts; an error when they cannot be read.
async fn pg_admin_health_failed_jobs(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(queue_name): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let Some(queue) = admin_health::known_queue(&queue_name) else {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("Unknown queue: {queue_name}"),
        ));
    };
    let pool = &state.store.pool;
    let counts = admin_health::read_queue_counts(pool, &[queue])
        .await
        .map_err(gov_db_error)?;
    let failed_jobs = admin_health::failed_jobs_for_queue(pool, queue)
        .await
        .map_err(|ou_jobs::JobError::Sqlx(err)| gov_db_error(err))?;
    let stats = counts.get(queue).copied().unwrap_or_default().to_json();
    Ok(Json(serde_json::json!({
        "name": queue,
        "stats": stats,
        "failedJobs": failed_jobs,
    }))
    .into_response())
}

/// `GET /clickhouse-cluster`: `{ connected, ...clusterHealth }`.
async fn pg_admin_health_ch_cluster(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let health = admin_health_clickhouse::clickhouse_cluster_health(
        &store.clickhouse,
        &store.clickhouse_cluster_name(),
        store.clickhouse.database(),
    )
    .await;
    Ok(Json(health).into_response())
}

/// `GET /clickhouse-telemetry-ingestion`: each signal's rows and size.
async fn pg_admin_health_ch_ingestion(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let ingestion = admin_health_clickhouse::telemetry_ingestion_by_signal(
        &store.clickhouse,
        &store.clickhouse_cluster_name(),
        store.clickhouse.database(),
    )
    .await;
    Ok(Json(ingestion).into_response())
}

/// `GET /clickhouse-telemetry-ingestion-by-project`: each project's rows per signal.
async fn pg_admin_health_ch_ingestion_by_project(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let store = &state.store;
    let ingestion = admin_health_clickhouse::telemetry_ingestion_by_project(
        &store.clickhouse,
        &store.pool,
        store.clickhouse.database(),
    )
    .await;
    Ok(Json(ingestion).into_response())
}

/// `GET /postgres-cluster` (`getPostgresClusterHealth`).
async fn pg_admin_health_pg_cluster(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    Ok(Json(admin_health::postgres_cluster_health(&state.store.pool).await).into_response())
}

/// `GET /postgres-activity` (`HealthDashboards.ts`): JWT-only master admin
/// (no static master API key) because it returns live statement text.
async fn pg_admin_health_pg_activity(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
    pg_require_instance_health(&state).await?;
    let snap = state.store.postgres_activity_snapshot().await;
    Ok((StatusCode::OK, Json(snap)).into_response())
}

/// `POST /query/{engine}` (`QueryConsole.ts`): JWT-only master admin, refused
/// on OneUptime Cloud and without the InstanceHealth feature; a statement that
/// is refused or fails answers `200 { success: false, error }` as Node's does.
async fn pg_admin_health_query(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(engine): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
    if state.is_billing_enabled {
        return Err(thrown(
            StatusCode::PAYMENT_REQUIRED,
            admin_query_console::QUERY_CONSOLE_NOT_ON_CLOUD_MESSAGE,
        ));
    }
    pg_require_instance_health(&state).await?;
    if !admin_query_console::QUERY_CONSOLE_ENGINES.contains(&engine.as_str()) {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("Unknown query engine: {engine}"),
        ));
    }
    let query = match &body["query"] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    if query.trim().is_empty() {
        return Err(thrown(StatusCode::BAD_REQUEST, "A query is required."));
    }
    let read_only = body["readOnly"] != Value::Bool(false);
    let row_limit = admin_query_console::resolve_row_limit(body.get("maxRows"));
    let store = &state.store;
    let targets = admin_query_console::ConsoleTargets {
        pool: &store.pool,
        clickhouse: &store.clickhouse,
        valkey: store.valkey(),
    };
    let answer =
        admin_query_console::run_console_query(&targets, &engine, &query, read_only, row_limit)
            .await;
    Ok(Json(answer).into_response())
}

fn parse_ch_datetime(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|ndt| ndt.and_utc())
}

fn extract_object_key_from_location(
    location: &str,
    manifest: Option<&Value>,
    folder_prefix: &str,
) -> String {
    if let Some(rest) = location.strip_prefix("s3://") {
        if let Some((_, key)) = rest.split_once('/') {
            return key.trim_start_matches('/').to_string();
        }
    }
    if let Some(rest) = location.strip_prefix("azure://") {
        let mut parts = rest.splitn(3, '/');
        let _ = parts.next();
        let _ = parts.next();
        if let Some(key) = parts.next() {
            return key.trim_start_matches('/').to_string();
        }
    }
    if let Some(name) = manifest.and_then(|m| m["name"].as_str()) {
        return format!("{folder_prefix}{name}/{BACKUP_POSTGRES_FILE_NAME}");
    }
    location.trim_start_matches('/').to_string()
}

fn extract_folder_prefix_from_location(
    location: &str,
    manifest: Option<&Value>,
    folder_prefix: &str,
) -> String {
    if let Some(name) = manifest.and_then(|m| m["name"].as_str()) {
        return format!("{folder_prefix}{name}/");
    }
    let key = extract_object_key_from_location(location, None, folder_prefix);
    if let Some((parent, _)) = key.rsplit_once('/') {
        format!("{parent}/")
    } else {
        key
    }
}

#[cfg(test)]
mod governance_unit_tests {
    use super::*;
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
    fn event_project_resolution_disable_check_and_location_helpers() {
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

        let before_on: Map<String, Value> =
            serde_json::from_value(json!({"enableAuditLogs": true})).unwrap_or_default();
        let after_off: Map<String, Value> =
            serde_json::from_value(json!({"enableAuditLogs": false})).unwrap_or_default();
        assert!(is_disabling_project_audit_logs(
            "Project",
            Some(&before_on),
            Some(&after_off)
        ));
        assert!(!is_disabling_project_audit_logs(
            "Monitor",
            Some(&before_on),
            Some(&after_off)
        ));

        assert!(parse_ch_datetime("2026-05-01T10:00:00Z").is_some());
        assert!(parse_ch_datetime("2026-05-01 10:00:00.123").is_some());
        assert!(parse_ch_datetime("2026-05-01 10:00:00").is_some());
        assert!(parse_ch_datetime("not-a-date").is_none());

        assert_eq!(
            extract_object_key_from_location(
                "s3://bk/oneuptime/backups/r1/postgres.dump",
                None,
                "oneuptime/backups/"
            ),
            "oneuptime/backups/r1/postgres.dump"
        );
        assert_eq!(
            extract_object_key_from_location(
                "azure://acct/cont/oneuptime/backups/r1/postgres.dump",
                None,
                "oneuptime/backups/"
            ),
            "oneuptime/backups/r1/postgres.dump"
        );
        let m = json!({"name": "20260501T000000Z-12345678"});
        assert_eq!(
            extract_object_key_from_location("local", Some(&m), "oneuptime/backups/"),
            "oneuptime/backups/20260501T000000Z-12345678/postgres.dump"
        );
        assert_eq!(
            extract_object_key_from_location("/rel/path.dump", None, "oneuptime/backups/"),
            "rel/path.dump"
        );
        assert_eq!(
            extract_folder_prefix_from_location("s3://bk/a/b/postgres.dump", None, "f/"),
            "a/b/"
        );
        assert_eq!(
            extract_folder_prefix_from_location("s3://bk/onlyfile", None, "f/"),
            "onlyfile"
        );
        assert_eq!(
            extract_object_key_from_location("s3://bucket-no-slash", None, "f/"),
            "s3://bucket-no-slash"
        );
        assert_eq!(
            extract_object_key_from_location("azure://acct/cont-no-key", None, "f/"),
            "azure://acct/cont-no-key"
        );
        assert_eq!(
            extract_folder_prefix_from_location("any", Some(&m), "f/"),
            "f/20260501T000000Z-12345678/"
        );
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
}
