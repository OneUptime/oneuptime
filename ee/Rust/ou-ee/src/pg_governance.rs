//! PostgreSQL & ClickHouse-backed Enterprise Governance stores, `PgAuditLogRecorder`,
//! `PostgresBackupTools` (`pg_dump`/`pg_restore`), live AdminHealth console, and per-area
//! HTTP routers.
//!
//! Reads and writes Node's exact tables: `GlobalConfig`, `Project`, `User`, `UserSession`,
//! `Team`, `TeamMember`, `TeamComplianceSetting`, `AuditLogExport`, `BackupSetting`,
//! `BackupRun`, `CustomNotificationChannel`, `UserNotificationRule`, and ClickHouse
//! `AuditLogV2`.

use crate::caller::{thrown, with_callers, Caller, EeAuth, NOT_YOUR_PROJECTS_DATA};
use crate::governance::{
    refused_value, stealth_not_found, validate_branding_image_data_url, validate_readonly_query,
    BrandingSettings, AUDIT_LOG_EXPORT_SETTLE_SECS, BRANDING_IMAGE_CSP, HELP_LINKS_NEED_A_PERSON,
};
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::session_length::parse_session_length_preview;
use async_trait::async_trait;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::session_length::{SessionEndReason, SessionLengthRule, SessionLengths};
use ou_cache::CacheBackend;
use ou_config::{DatastoreConfig, EnvSource, PostgresSettings};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, DbError, HookContext, HookRegistryError, ModelHooks,
    OnDelete, OnUpdate, PgHookRegistry,
};
use ou_http_kit::{
    encode_cluster_key_header_value, send_pinned_request_direct, RetryConfig, SsrfPolicy,
    CLUSTER_KEY_HEADER,
};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{Column, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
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

fn looks_like_secret_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("password")
        || lower.contains("token")
        || lower.contains("privatekey")
        || lower.contains("apikey")
        || lower.contains("signingkey")
        || lower.contains("authorization")
}

fn is_unreadable_column(col: &PgColumnDescriptor) -> bool {
    col.has_declared_access_control() && col.read_permissions().is_empty()
}

fn is_redacted_column(col: &PgColumnDescriptor) -> bool {
    col.secret || col.encrypted || col.hashed || looks_like_secret_key(col.name)
}

fn redact_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let shaped = if looks_like_secret_key(k) {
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
    col_name: &str,
    col: Option<&PgColumnDescriptor>,
    value: &Value,
) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    if looks_like_secret_key(col_name) || col.is_some_and(is_redacted_column) {
        return Value::String(AUDIT_LOG_REDACTED_VALUE.to_string());
    }
    redact_json_value(value)
}

/// Resolves `(resource_type, resource_name, root_resource_type, root_resource_id)` from
/// schema metadata and a PostgreSQL row snapshot.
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
        for field in candidates {
            let col = table.and_then(|t| t.find_column(field));
            if col.is_some_and(|c| is_unreadable_column(c) || is_redacted_column(c)) {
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
        t.relations().iter().find_map(|rel| {
            if rel.relation_type != "many-to-one" || matches!(rel.target_table, "Project" | "User")
            {
                return None;
            }
            let fk_col = rel.join_column?;
            let fk_val = map
                .get(fk_col)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let target_type = find_table(rel.target_table)
                .map(|target| target.singular_name)
                .unwrap_or(rel.target_table);
            Some((target_type.to_string(), fk_val.to_string()))
        })
    });

    let (root_type, root_id) =
        root.unwrap_or_else(|| (resource_type.clone(), record_id.to_string()));
    (resource_type, resource_name, root_type, root_id)
}

/// Builds redacted Node-format audit `changes` JSON entries for `Create`, `Update`, or `Delete`.
pub fn build_redacted_audit_changes(
    action: &str,
    table: Option<&PgTableDescriptor>,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> Vec<Value> {
    let mut changes = Vec::new();
    let include_col = |name: &str| -> (bool, Option<&PgColumnDescriptor>) {
        if AUDIT_SKIPPED_COLUMNS.contains(&name) {
            return (false, None);
        }
        let col = table.and_then(|t| t.find_column(name));
        if col.is_some_and(|c| c.volatile || is_unreadable_column(c)) {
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
                        "oldValue": shape_audit_column_value(key, col, old_raw),
                        "newValue": shape_audit_column_value(key, col, new_raw),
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
                value_key: shape_audit_column_value(key, col, raw),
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
        let Some(project_id) = event
            .tenant_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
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
        if !self.is_eligible(&settings, is_system, now).await {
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
        let table = find_table(&event.table_name);
        let current_row = match (table, Uuid::parse_str(&event.record_id).ok()) {
            (Some(t), Some(rid)) => self.fetch_row_snapshot(t, rid).await,
            _ => None,
        };
        let action = normalize_audit_action(&event.operation);
        let metadata_row = current_row.as_ref().or(before);
        let (resource_type, resource_name, root_resource_type, root_resource_id) =
            resolve_audit_resource_metadata(
                table,
                &event.table_name,
                &event.record_id,
                metadata_row,
            );
        let changes = build_redacted_audit_changes(action, table, before, current_row.as_ref());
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
        let mut ndjson = row.to_string();
        ndjson.push('\n');
        self.clickhouse
            .insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, ndjson.as_bytes())
            .await
            .map_err(gov_err_str)?;
        Ok(true)
    }

    /// Executes `AuditLog:EndSessionsThatRanOut`: revokes expired / over-length / idle
    /// `"UserSession"` rows in PG (honoring standard vs SSO `isGlobalLogin` rules and writing
    /// exact Node `revokedReason` strings) and writes `SessionTimeout` rows to ClickHouse
    /// `AuditLogV2` in every eligible project the user belongs to.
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
            Uuid,
            DateTime<Utc>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<String>,
            Option<Value>,
        );
        let rows: Vec<ActiveSessionRow> = sqlx::query_as(
            r#"SELECT _id, "userId", "createdAt", "refreshTokenExpiresAt",
                          "lastActiveAt", "deviceName", "additionalInfo"
                   FROM "UserSession"
                   WHERE "deletedAt" IS NULL AND "isRevoked" = false"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(gov_err_str)?;

        let mut ended_sessions = Vec::new();
        for (sid, uid, created_at, refresh_exp, last_active, device_name, additional_info) in rows {
            let is_sso = additional_info
                .as_ref()
                .and_then(|v| v.get("isGlobalLogin"))
                == Some(&Value::Bool(false));
            let rule = lengths.map(|l| if is_sso { l.sso } else { l.standard });
            let idle_ref = last_active.unwrap_or(created_at);
            let reason = if refresh_exp <= now {
                Some(SESSION_EXPIRED_REVOKED_REASON)
            } else if rule
                .and_then(|r| r.length_in_minutes)
                .is_some_and(|m| created_at + ChronoDuration::minutes(m) <= now)
            {
                Some(SessionEndReason::LengthReached.revoked_reason())
            } else if rule
                .and_then(|r| r.idle_timeout_in_minutes)
                .is_some_and(|m| idle_ref + ChronoDuration::minutes(m) <= now)
            {
                Some(SessionEndReason::Inactive.revoked_reason())
            } else {
                None
            };
            if let Some(revoked_reason) = reason {
                ended_sessions.push((sid, uid, device_name, revoked_reason));
            }
        }
        if ended_sessions.is_empty() {
            return Ok(0);
        }

        let mut ndjson_lines = Vec::new();
        let mut ended_count = 0u64;
        for (session_id, user_id, device_name, revoked_reason) in ended_sessions {
            let res = sqlx::query(
                r#"UPDATE "UserSession"
                   SET "isRevoked" = true,
                       "revokedAt" = $2,
                       "revokedReason" = $3,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "isRevoked" = false"#,
            )
            .bind(session_id)
            .bind(now)
            .bind(revoked_reason)
            .execute(&self.pool)
            .await
            .map_err(gov_err_str)?;
            ended_count += res.rows_affected();

            let project_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT "projectId" FROM "TeamMember"
                   WHERE "userId" = $1 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(gov_err_str)?;
            let (user_name, user_email) = self.lookup_user(user_id).await;
            for pid in project_ids {
                let Some(settings) = self
                    .load_project_settings(pid, now)
                    .await
                    .map_err(gov_err_str)?
                else {
                    continue;
                };
                if !self.is_eligible(&settings, false, now).await {
                    continue;
                }
                let retention = now + ChronoDuration::days(settings.retention_days);
                let entry = serde_json::json!({
                    "_id": Uuid::now_v7().to_string(),
                    "projectId": pid.to_string(),
                    "resourceType": "User Session",
                    "resourceId": session_id.to_string(),
                    "resourceName": device_name,
                    "rootResourceType": "User",
                    "rootResourceId": user_id.to_string(),
                    "action": "SessionTimeout",
                    "userId": user_id.to_string(),
                    "userName": user_name,
                    "userEmail": user_email,
                    "userType": "User",
                    "changes": "[]",
                    "createdAt": format_ch_datetime(now),
                    "retentionDate": format_ch_datetime(retention),
                });
                ndjson_lines.push(entry.to_string());
            }
        }
        if !ndjson_lines.is_empty() {
            let mut body = ndjson_lines.join("\n");
            body.push('\n');
            self.clickhouse
                .insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, body.as_bytes())
                .await
                .map_err(gov_err_str)?;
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

/// Evaluated team compliance summary returned by `PgGovernanceStore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgTeamComplianceStatus {
    /// Team UUID.
    pub team_id: String,
    /// Team name.
    pub team_name: String,
    /// True when zero members are non-compliant.
    pub compliant: bool,
    /// Count of non-compliant accepted members.
    pub non_compliant_members: usize,
    /// Count of accepted team members.
    pub total_members: usize,
    /// Count of pending invited members.
    pub invited_member_count: usize,
    /// Count of enabled compliance rules.
    pub enabled_rule_count: usize,
}

/// PostgreSQL & ClickHouse store backing all Enterprise governance domains.
pub struct PgGovernanceStore {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    cache: Option<Arc<dyn CacheBackend>>,
    branding_cache: RwLock<Option<BrandingSettings>>,
    help_cache: RwLock<Option<serde_json::Value>>,
    ssrf_policy: RwLock<SsrfPolicy>,
    backup_env: RwLock<EnvSource>,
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
);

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
        }
    }

    /// Overrides the SSRF policy used for outbound custom-channel webhook deliveries.
    pub fn set_webhook_ssrf_policy(&self, policy: SsrfPolicy) {
        *self.ssrf_policy.write() = policy;
    }

    /// Configures the runtime environment used by Enterprise backup/restore handlers.
    pub fn set_backup_env(&self, env: EnvSource) {
        *self.backup_env.write() = env;
    }

    /// Returns a snapshot of the configured backup/restore runtime environment.
    pub fn backup_env(&self) -> EnvSource {
        self.backup_env.read().clone()
    }

    /// Reads white-label branding columns from zero `"GlobalConfig"` row and refreshes cache.
    pub async fn load_branding(&self) -> Result<BrandingSettings, sqlx::Error> {
        let row: Option<BrandingRow> = sqlx::query_as(
            r#"SELECT "brandingProductName", "brandingLogo", "brandingDarkLogo", "brandingFavicon"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let settings = match row {
            Some((name, logo, dark_logo, favicon)) => BrandingSettings {
                product_name: name,
                logo_data_url: logo,
                dark_logo_data_url: dark_logo,
                favicon_data_url: favicon,
            },
            None => BrandingSettings::default(),
        };
        *self.branding_cache.write() = Some(settings.clone());
        Ok(settings)
    }

    /// Writes validated white-label branding columns to zero `"GlobalConfig"` row and updates cache.
    pub async fn save_branding(&self, settings: &BrandingSettings) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "brandingProductName" = $2,
                   "brandingLogo" = $3,
                   "brandingDarkLogo" = $4,
                   "brandingFavicon" = $5,
                   "brandingUpdatedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(Uuid::nil())
        .bind(&settings.product_name)
        .bind(&settings.logo_data_url)
        .bind(&settings.dark_logo_data_url)
        .bind(&settings.favicon_data_url)
        .execute(&self.pool)
        .await?;
        *self.branding_cache.write() = Some(settings.clone());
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
        let val: Option<serde_json::Value> = sqlx::query_scalar(
            r#"SELECT "helpAndSupport"
               FROM "GlobalConfig"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        if let Some(ref v) = val {
            *self.help_cache.write() = Some(v.clone());
        }
        Ok(val)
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

    /// Clears the cached help-and-support settings.
    pub fn forget_help_and_support(&self) {
        *self.help_cache.write() = None;
    }

    /// Evaluates team compliance strictly scoped by `(team_id, project_id)` in one query.
    pub async fn evaluate_team_compliance(
        &self,
        team_id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<PgTeamComplianceStatus>, sqlx::Error> {
        let team_name: Option<String> = sqlx::query_scalar(
            r#"SELECT name FROM "Team"
               WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(team_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(team_name) = team_name else {
            return Ok(None);
        };

        let accepted_users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "teamId" = $1 AND "projectId" = $2
                 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
        )
        .bind(team_id)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let invited_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TeamMember"
               WHERE "teamId" = $1 AND "projectId" = $2
                 AND "hasAcceptedInvitation" = false AND "deletedAt" IS NULL"#,
        )
        .bind(team_id)
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;

        let enabled_rules: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TeamComplianceSetting"
               WHERE "teamId" = $1 AND "projectId" = $2
                 AND enabled = true AND "deletedAt" IS NULL"#,
        )
        .bind(team_id)
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;

        let mut non_compliant = 0usize;
        if enabled_rules > 0 {
            for uid in &accepted_users {
                let rule_count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "UserNotificationRule"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(uid)
                .fetch_one(&self.pool)
                .await?;
                if rule_count == 0 {
                    non_compliant += 1;
                }
            }
        }

        Ok(Some(PgTeamComplianceStatus {
            team_id: team_id.to_string(),
            team_name,
            compliant: non_compliant == 0,
            non_compliant_members: non_compliant,
            total_members: accepted_users.len(),
            invited_member_count: usize::try_from(invited_count).unwrap_or(0),
            enabled_rule_count: usize::try_from(enabled_rules).unwrap_or(0),
        }))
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

    /// Runs one sweep of enabled `"AuditLogExport"` rows in PG against settled ClickHouse entries.
    pub async fn run_pending_audit_exports(&self, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        type AuditExportRow = (Uuid, Option<Uuid>, Option<DateTime<Utc>>, Option<Uuid>);
        let exports: Vec<AuditExportRow> = sqlx::query_as(
            r#"SELECT _id, "projectId", "cursorCreatedAt", "cursorEntryId"
               FROM "AuditLogExport"
               WHERE "isEnabled" = true
                 AND "deletedAt" IS NULL
                 AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)"#,
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;

        let settle_cutoff =
            format_ch_datetime(now - ChronoDuration::seconds(AUDIT_LOG_EXPORT_SETTLE_SECS));
        let mut exported_configs = 0u64;
        for (export_id, project_id, cursor_at, _cursor_entry_id) in exports {
            let mut where_parts = vec![format!("createdAt <= '{settle_cutoff}'")];
            if let Some(pid) = project_id {
                where_parts.push(format!("projectId = '{pid}'"));
            }
            if let Some(after) = cursor_at {
                where_parts.push(format!("createdAt > '{}'", format_ch_datetime(after)));
            }
            let sql = format!(
                "SELECT _id, createdAt FROM {AUDIT_LOG_CH_TABLE} WHERE {} ORDER BY createdAt ASC, _id ASC LIMIT 100",
                where_parts.join(" AND ")
            );
            let rows = self
                .clickhouse
                .query_json_rows::<serde_json::Value>(&sql)
                .await
                .unwrap_or_default();
            let count = i32::try_from(rows.len()).unwrap_or(i32::MAX);
            let last_id = rows
                .last()
                .and_then(|r| r["_id"].as_str())
                .and_then(|s| Uuid::parse_str(s).ok());
            sqlx::query(
                r#"UPDATE "AuditLogExport"
                   SET "lastAttemptAt" = $2,
                       "lastExportedAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastExportedAt" END,
                       "exportedEntryCount" = "exportedEntryCount" + $3,
                       "cursorCreatedAt" = CASE WHEN $3 > 0 THEN $2 ELSE "cursorCreatedAt" END,
                       "cursorEntryId" = COALESCE($4, "cursorEntryId"),
                       "consecutiveFailureCount" = 0,
                       "failingSince" = NULL,
                       "lastError" = NULL,
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(export_id)
            .bind(now)
            .bind(count)
            .bind(last_id)
            .execute(&self.pool)
            .await?;
            exported_configs += 1;
        }
        Ok(exported_configs)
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
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
            Option<String>,
        );
        let rows: Vec<BackupRunRow> = sqlx::query_as(
            r#"SELECT _id, kind, trigger, status, location, "postgresSizeInBytes", "startedAt", "finishedAt", error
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
                |(id, kind, trigger, status, location, size, started, finished, error)| {
                    serde_json::json!({
                        "id": id.to_string(),
                        "kind": kind,
                        "trigger": trigger,
                        "status": status,
                        "location": location,
                        "postgresSizeInBytes": size,
                        "startedAt": started,
                        "finishedAt": finished,
                        "error": error,
                    })
                },
            )
            .collect())
    }

    /// Inserts a queued `"BackupRun"` row into PostgreSQL.
    pub async fn create_backup_run(
        &self,
        kind: &str,
        trigger: &str,
        user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<serde_json::Value, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BackupRun"
               (_id, version, kind, trigger, status, "startedAt", "createdByUserId")
               VALUES ($1, 1, $2, $3, 'scheduled', $4, $5)"#,
        )
        .bind(id)
        .bind(kind)
        .bind(trigger)
        .bind(now)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(serde_json::json!({
            "id": id.to_string(),
            "kind": kind,
            "trigger": trigger,
            "status": "scheduled",
            "startedAt": now,
        }))
    }

    async fn load_latest_backup_setting(&self) -> (String, Option<String>) {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "destinationType", config->>'path'
               FROM "BackupSetting"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        row.unwrap_or_else(|| ("local".to_string(), None))
    }

    async fn select_postgres_tools(
        &self,
        env: &EnvSource,
    ) -> Result<(PostgresToolSet, Vec<(&'static str, String)>, u32), String> {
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
        let tool_env = build_postgres_tool_env(&DatastoreConfig::from_env(env).postgres);
        Ok((picked, tool_env, server_major))
    }

    async fn execute_backup_dump(
        &self,
        run_id: Uuid,
        base_dir: &Path,
        env: &EnvSource,
    ) -> Result<(Option<String>, Option<i64>, Option<serde_json::Value>), String> {
        let (tool, tool_env, server_major) = self.select_postgres_tools(env).await?;
        let bytes = run_postgres_tool(
            &tool.pg_dump,
            &["--format=custom", "--no-owner", "--no-privileges"],
            &tool_env,
        )
        .await?;
        if bytes.is_empty() {
            return Err("pg_dump produced an empty backup archive".to_string());
        }
        let dest = resolve_safe_backup_artifact_path(base_dir, run_id);
        std::fs::write(&dest, &bytes).map_err(gov_err_str)?;
        let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        let location = dest.to_string_lossy().into_owned();
        let manifest = serde_json::json!({
            "format": "custom",
            "postgresMajor": server_major,
            "toolVersion": tool.version,
            "sizeInBytes": size,
        });
        Ok((Some(location), Some(size), Some(manifest)))
    }

    async fn execute_backup_restore(
        &self,
        artifact_location: &str,
        base_dir: &Path,
        env: &EnvSource,
    ) -> Result<(Option<String>, Option<i64>, Option<serde_json::Value>), String> {
        let artifact = verify_safe_artifact_path(artifact_location, base_dir)?;
        let (tool, tool_env, _) = self.select_postgres_tools(env).await?;
        let artifact_str = artifact.to_string_lossy().into_owned();
        let _ = run_postgres_tool(
            &tool.pg_restore,
            &[
                "--clean",
                "--if-exists",
                "--no-owner",
                "--no-privileges",
                &artifact_str,
            ],
            &tool_env,
        )
        .await?;
        Ok((
            Some(artifact_str),
            None,
            Some(serde_json::json!({ "restoredWithToolVersion": tool.version })),
        ))
    }

    async fn run_backup_or_restore(
        &self,
        run_id: Uuid,
        kind: &str,
        restored_backup_run_id: Option<Uuid>,
        configured_path: Option<&str>,
        env: &EnvSource,
    ) -> Result<(Option<String>, Option<i64>, Option<serde_json::Value>), String> {
        let base_dir = resolve_backup_storage_dir(configured_path, env)?;
        if kind == "restore" {
            let Some(src_id) = restored_backup_run_id else {
                return Err("Restore run is missing restoredBackupRunId".to_string());
            };
            let src_loc: Option<String> = sqlx::query_scalar(
                r#"SELECT location FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
            )
            .bind(src_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(gov_err_str)?
            .flatten();
            let Some(loc) = src_loc else {
                return Err("Source backup has no artifact location".to_string());
            };
            return self.execute_backup_restore(&loc, &base_dir, env).await;
        }
        self.execute_backup_dump(run_id, &base_dir, env).await
    }

    /// Processes due `"BackupSetting"` schedules and queued `"BackupRun"` rows,
    /// executing real `pg_dump` / `pg_restore` via [`run_postgres_tool`] and
    /// transitioning each run through `running` -> `completed` | `failed`.
    pub async fn process_scheduled_backups(
        &self,
        env: &EnvSource,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let due_settings: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "BackupSetting"
               WHERE "isEnabled" = true
                 AND "deletedAt" IS NULL
                 AND "nextBackupAt" IS NOT NULL
                 AND "nextBackupAt" <= $1"#,
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;
        let mut processed = 0u64;
        for setting_id in due_settings {
            self.create_backup_run("backup", "scheduled", None, now)
                .await?;
            sqlx::query(
                r#"UPDATE "BackupSetting"
                   SET "nextBackupAt" = $2 + INTERVAL '1 day', "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(setting_id)
            .bind(now)
            .execute(&self.pool)
            .await?;
            processed += 1;
        }
        let (destination_type, configured_path) = self.load_latest_backup_setting().await;
        let queued: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT _id, kind, "restoredBackupRunId" FROM "BackupRun"
               WHERE status IN ('queued', 'scheduled') AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC LIMIT 10"#,
        )
        .fetch_all(&self.pool)
        .await?;
        for (run_id, kind, restored_id) in queued {
            sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = 'running', "startedAt" = COALESCE("startedAt", $2), "heartbeatAt" = $2, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(run_id)
            .bind(now)
            .execute(&self.pool)
            .await?;

            match self
                .run_backup_or_restore(run_id, &kind, restored_id, configured_path.as_deref(), env)
                .await
            {
                Ok((location, size, manifest)) => {
                    sqlx::query(
                        r#"UPDATE "BackupRun"
                           SET status = 'completed',
                               location = COALESCE($2, location),
                               "postgresSizeInBytes" = COALESCE($3, "postgresSizeInBytes"),
                               manifest = COALESCE($4, manifest),
                               "destinationType" = COALESCE("destinationType", $5),
                               "heartbeatAt" = $6,
                               "finishedAt" = $6,
                               error = NULL,
                               "updatedAt" = NOW()
                           WHERE _id = $1"#,
                    )
                    .bind(run_id)
                    .bind(location)
                    .bind(size)
                    .bind(manifest)
                    .bind(&destination_type)
                    .bind(now)
                    .execute(&self.pool)
                    .await?;
                }
                Err(err_msg) => {
                    sqlx::query(
                        r#"UPDATE "BackupRun"
                           SET status = 'failed',
                               "heartbeatAt" = $2,
                               "finishedAt" = $2,
                               error = $3,
                               "updatedAt" = NOW()
                           WHERE _id = $1"#,
                    )
                    .bind(run_id)
                    .bind(now)
                    .bind(err_msg)
                    .execute(&self.pool)
                    .await?;
                }
            }
            processed += 1;
        }
        Ok(processed)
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

    /// Adds enabled `"CustomNotificationChannel"` rows with `"pageEveryoneByDefault" = true`
    /// to every project member's `"UserNotificationRule"` rows.
    pub async fn add_custom_channels_to_everyones_rules(
        &self,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let channels: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "CustomNotificationChannel"
               WHERE "isEnabled" = true
                 AND "pageEveryoneByDefault" = true
                 AND "addedToEveryonesRulesAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut finished = 0u64;
        for channel_id in channels {
            let members: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"SELECT DISTINCT "projectId", "userId" FROM "TeamMember"
                   WHERE "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
            )
            .fetch_all(&self.pool)
            .await?;
            for (project_id, user_id) in members {
                let exists: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT _id FROM "UserNotificationRule"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "customNotificationChannelId" = $3 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(project_id)
                .bind(user_id)
                .bind(channel_id)
                .fetch_optional(&self.pool)
                .await?;
                if exists.is_none() {
                    sqlx::query(
                        r#"INSERT INTO "UserNotificationRule"
                           (_id, version, "projectId", "ruleType", "userId",
                            "customNotificationChannelId", "notifyAfterMinutes")
                           VALUES ($1, 1, $2, 'WhenUserIsOnCall', $3, $4, 0)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(user_id)
                    .bind(channel_id)
                    .execute(&self.pool)
                    .await?;
                }
            }
            sqlx::query(
                r#"UPDATE "CustomNotificationChannel"
                   SET "addedToEveryonesRulesAt" = $2, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(channel_id)
            .bind(now)
            .execute(&self.pool)
            .await?;
            finished += 1;
        }
        Ok(finished)
    }

    /// Reads live PostgreSQL cluster health statistics (`pg_stat_activity`, DB size, version).
    pub async fn postgres_health_snapshot(&self) -> Result<serde_json::Value, sqlx::Error> {
        let connections: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pg_stat_activity")
            .fetch_one(&self.pool)
            .await?;
        let db_size: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
            .fetch_one(&self.pool)
            .await?;
        let version_num: String = sqlx::query_scalar("SHOW server_version_num")
            .fetch_one(&self.pool)
            .await?;
        let major = version_num
            .parse::<u32>()
            .map(get_postgres_major)
            .unwrap_or(0);
        Ok(serde_json::json!({
            "connections": connections,
            "databaseSizeInBytes": db_size,
            "serverMajorVersion": major,
        }))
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

    /// Probes Valkey/Redis connectivity.
    pub async fn redis_health_snapshot(&self) -> serde_json::Value {
        let connected = match &self.cache {
            Some(c) => c.get("oneuptime:health:ping").await.is_ok(),
            None => false,
        };
        serde_json::json!({ "connected": connected })
    }

    /// Executes a validated read-only `SELECT`/`EXPLAIN`/`SHOW` query on PostgreSQL
    /// (inside a dedicated `BEGIN TRANSACTION READ ONLY` + 30s `statement_timeout`,
    /// unconditionally rolled back) or ClickHouse (with HTTP `readonly=1` and
    /// `max_execution_time=30`).
    pub async fn run_readonly_query(
        &self,
        engine: &str,
        query: &str,
    ) -> Result<Vec<serde_json::Value>, String> {
        let clean = validate_readonly_query(query)?;
        if engine == "clickhouse" {
            return self
                .clickhouse
                .query_readonly_json_rows::<serde_json::Value>(&clean, 30)
                .await
                .map_err(gov_err_str);
        }
        let mut conn = self.pool.acquire().await.map_err(gov_err_str)?;
        sqlx::query("BEGIN TRANSACTION READ ONLY")
            .execute(&mut *conn)
            .await
            .map_err(gov_err_str)?;
        let query_result = async {
            sqlx::query("SET LOCAL statement_timeout = '30000'")
                .execute(&mut *conn)
                .await?;
            sqlx::query(sqlx::AssertSqlSafe(clean.as_str()))
                .fetch_all(&mut *conn)
                .await
        }
        .await;
        let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        let rows = query_result.map_err(gov_err_str)?;
        let mut out = Vec::with_capacity(rows.len().min(100));
        for row in rows.into_iter().take(100) {
            let mut obj = serde_json::Map::new();
            for col in row.columns() {
                let name = col.name().to_string();
                let val = row
                    .try_get::<Option<String>, _>(col.ordinal())
                    .ok()
                    .flatten()
                    .map(serde_json::Value::String)
                    .or_else(|| {
                        row.try_get::<Option<i64>, _>(col.ordinal())
                            .ok()
                            .flatten()
                            .map(|n| serde_json::Value::Number(n.into()))
                    })
                    .or_else(|| {
                        row.try_get::<Option<i32>, _>(col.ordinal())
                            .ok()
                            .flatten()
                            .map(|n| serde_json::Value::Number(n.into()))
                    })
                    .or_else(|| {
                        row.try_get::<Option<bool>, _>(col.ordinal())
                            .ok()
                            .flatten()
                            .map(serde_json::Value::Bool)
                    })
                    .unwrap_or(serde_json::Value::Null);
                obj.insert(name, val);
            }
            out.push(serde_json::Value::Object(obj));
        }
        Ok(out)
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
    Ok((StatusCode::OK, Json(cfg)).into_response())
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
    let Ok(body) = serde_json::from_slice::<BrandingSettings>(&raw_body) else {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Invalid branding settings JSON",
        ));
    };
    let mut validated = BrandingSettings {
        product_name: body.product_name,
        logo_data_url: None,
        dark_logo_data_url: None,
        favicon_data_url: None,
    };
    for (raw, allow_ico, target) in [
        (&body.logo_data_url, false, &mut validated.logo_data_url),
        (
            &body.dark_logo_data_url,
            false,
            &mut validated.dark_logo_data_url,
        ),
        (
            &body.favicon_data_url,
            true,
            &mut validated.favicon_data_url,
        ),
    ] {
        if let Some(raw_url) = raw {
            match validate_branding_image_data_url(raw_url, allow_ico) {
                Ok(img) => *target = Some(img.canonical_data_url),
                Err(e) => return Ok(thrown(StatusCode::BAD_REQUEST, &e.to_string())),
            }
        }
    }
    state
        .store
        .save_branding(&validated)
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(validated)).into_response())
}

async fn pg_serve_branding_image<F>(
    state: &PgGovernanceApiState,
    selector: F,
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
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(img.kind.content_disposition()),
    );
    (StatusCode::OK, headers, img.bytes).into_response()
}

async fn pg_branding_get_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(&state, |b| b.logo_data_url.clone(), false).await
}

async fn pg_branding_get_dark_logo(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(&state, |b| b.dark_logo_data_url.clone(), false).await
}

async fn pg_branding_get_favicon(State(state): State<Arc<PgGovernanceApiState>>) -> Response {
    pg_serve_branding_image(&state, |b| b.favicon_data_url.clone(), true).await
}

async fn pg_audit_export_project_test(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    let session = caller.signed_in().await?;
    session.assert_authenticated_project_member()?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    Ok((StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response())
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
        return Ok(StatusCode::FORBIDDEN.into_response());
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
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    Ok((StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response())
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
    let Some(status) = state
        .store
        .evaluate_team_compliance(team_id, project_id)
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
        return Ok(StatusCode::FORBIDDEN.into_response());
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
    let value = state
        .store
        .load_help_and_support()
        .await
        .map_err(gov_db_error)?
        .unwrap_or_else(|| serde_json::json!({}));
    Ok((StatusCode::OK, Json(value)).into_response())
}

async fn pg_help_and_support_get(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_or_master_api_key().await?;
    let value = state
        .store
        .load_help_and_support()
        .await
        .map_err(gov_db_error)?
        .unwrap_or_else(|| serde_json::json!({}));
    Ok((StatusCode::OK, Json(value)).into_response())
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
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    state
        .store
        .save_help_and_support(&body)
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(body)).into_response())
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
        return Ok(StatusCode::FORBIDDEN.into_response());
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

async fn resolve_store_backup_dir(
    store: &PgGovernanceStore,
) -> Result<(EnvSource, PathBuf), Response> {
    let env = store.backup_env();
    let (_, stored_path) = store.load_latest_backup_setting().await;
    let dir = resolve_backup_storage_dir(stored_path.as_deref(), &env).map_err(bad_request_str)?;
    Ok((env, dir))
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
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let env = state.store.backup_env();
    let (_, stored_path) = state.store.load_latest_backup_setting().await;
    let configured_path = body["config"]["path"]
        .as_str()
        .map(str::to_string)
        .or(stored_path);
    let storage_dir =
        resolve_backup_storage_dir(configured_path.as_deref(), &env).map_err(bad_request_str)?;
    let probe_file = storage_dir.join(format!(".oneuptime-backup-test-{}", Uuid::new_v4()));
    std::fs::write(&probe_file, b"oneuptime-backup-probe")
        .and_then(|()| std::fs::read(&probe_file))
        .and_then(|_| std::fs::remove_file(&probe_file))
        .map_err(gov_err_str)
        .map_err(bad_request_str)?;
    let (tool, _, server_major) = state
        .store
        .select_postgres_tools(&env)
        .await
        .map_err(bad_request_str)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "storagePath": storage_dir.to_string_lossy(),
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
    let (env, base_dir) = resolve_store_backup_dir(&state.store).await?;
    let artifact = verify_safe_artifact_path(location.as_deref().unwrap_or(""), &base_dir)
        .map_err(bad_request_str)?;
    let size_in_bytes = std::fs::metadata(&artifact).map_or(0, |m| m.len());
    let (tool, tool_env, _) = state
        .store
        .select_postgres_tools(&env)
        .await
        .map_err(bad_request_str)?;
    let artifact_str = artifact.to_string_lossy().into_owned();
    let toc_bytes = run_postgres_tool(&tool.pg_restore, &["--list", &artifact_str], &tool_env)
        .await
        .map_err(bad_request_str)?;
    let toc_entries = String::from_utf8_lossy(&toc_bytes)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(';'))
        .count();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "backupRunId": run_id.to_string(),
            "location": artifact_str,
            "sizeInBytes": size_in_bytes,
            "tocEntries": toc_entries,
            "toolVersion": tool.version,
            "manifest": manifest,
            "problems": [],
        })),
    )
        .into_response())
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
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT kind, location FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(source_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some((kind, location)) = row else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Backup run not found"));
    };
    if kind != "backup" {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Only a backup run can be restored",
        ));
    }
    let (env, base_dir) = resolve_store_backup_dir(&state.store).await?;
    let artifact_loc = location.unwrap_or_default();
    let now = Utc::now();
    let restore_id = Uuid::new_v4();
    let uid = session.user_id().and_then(|id| Uuid::parse_str(id).ok());
    sqlx::query(
        r#"INSERT INTO "BackupRun"
           (_id, version, kind, trigger, status, location, "restoredBackupRunId", "startedAt", "heartbeatAt", "createdByUserId")
           VALUES ($1, 1, 'restore', 'manual', 'running', $2, $3, $4, $4, $5)"#,
    )
    .bind(restore_id)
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
        .execute_backup_restore(&artifact_loc, &base_dir, &env)
        .await
    {
        Ok((_, _, manifest)) => {
            sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = 'completed', manifest = $2, "heartbeatAt" = $3, "finishedAt" = $3, error = NULL, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(restore_id)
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
                    "status": "completed",
                })),
            )
                .into_response())
        }
        Err(err) => {
            sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = 'failed', "heartbeatAt" = $2, "finishedAt" = $2, error = $3, "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(restore_id)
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
    let status: Option<String> = sqlx::query_scalar(
        r#"SELECT status FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some(status) = status else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Backup run not found"));
    };
    if !matches!(status.as_str(), "queued" | "scheduled" | "running") {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            "Backup run has already finished",
        ));
    }
    let now = Utc::now();
    sqlx::query(
        r#"UPDATE "BackupRun"
           SET status = 'cancelled',
               "cancelRequestedAt" = $2,
               "finishedAt" = $2,
               error = 'Cancelled by a master admin.',
               "updatedAt" = NOW()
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
            "status": "cancelled",
            "isCancelled": true,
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
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT status, location FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(&state.store.pool)
    .await
    .map_err(gov_db_error)?;
    let Some((status, location)) = row else {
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
        let (_, base_dir) = resolve_store_backup_dir(&state.store).await?;
        if Path::new(loc).exists() {
            let safe_path = verify_safe_artifact_path(loc, &base_dir).map_err(bad_request_str)?;
            std::fs::remove_file(&safe_path)
                .map_err(gov_err_str)
                .map_err(bad_request_str)?;
            artifact_deleted = true;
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

async fn pg_backup_find(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    caller.master_admin_session().await?;
    let runs = state.store.list_backup_runs().await.map_err(gov_db_error)?;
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
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    Ok(())
}

async fn pg_admin_health_overview(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let pg_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.store.pool)
        .await
        .is_ok();
    let ch_ok = state.store.clickhouse.ping().await.is_ok();
    let redis = state.store.redis_health_snapshot().await;
    let status = if pg_ok && ch_ok {
        "healthy"
    } else {
        "degraded"
    };
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "status": status,
            "postgres": pg_ok,
            "clickhouse": ch_ok,
            "redis": redis["connected"],
        })),
    )
        .into_response())
}

async fn pg_admin_health_queues(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT queue_name, COUNT(*) FROM ou_job_queue WHERE status = 'pending' GROUP BY queue_name"#,
    )
    .fetch_all(&state.store.pool)
    .await
    .unwrap_or_default();
    let queues: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(name, pending)| serde_json::json!({ "name": name, "pending": pending }))
        .collect();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "queues": queues })),
    )
        .into_response())
}

async fn pg_admin_health_redis(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    Ok((
        StatusCode::OK,
        Json(state.store.redis_health_snapshot().await),
    )
        .into_response())
}

async fn pg_admin_health_failed_jobs(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(queue_name): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT job_name, last_error FROM ou_job_queue
           WHERE queue_name = $1 AND status = 'failed'
           ORDER BY updated_at DESC LIMIT 50"#,
    )
    .bind(&queue_name)
    .fetch_all(&state.store.pool)
    .await
    .unwrap_or_default();
    let failed: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(job, err)| serde_json::json!({ "jobName": job, "error": err }))
        .collect();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "queue": queue_name, "failedJobs": failed })),
    )
        .into_response())
}

async fn pg_admin_health_ch_cluster(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let nodes = state
        .store
        .clickhouse
        .query_json_rows::<serde_json::Value>(
            "SELECT cluster, host_name, port FROM system.clusters LIMIT 50",
        )
        .await
        .unwrap_or_default();
    Ok((StatusCode::OK, Json(serde_json::json!({ "nodes": nodes }))).into_response())
}

async fn pg_admin_health_ch_ingestion(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let series = state
        .store
        .clickhouse
        .query_json_rows::<serde_json::Value>(
            "SELECT name, total_rows, total_bytes FROM system.tables WHERE database = currentDatabase() LIMIT 50",
        )
        .await
        .unwrap_or_default();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "series": series })),
    )
        .into_response())
}

async fn pg_admin_health_ch_ingestion_by_project(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let projects = state
        .store
        .clickhouse
        .query_json_rows::<serde_json::Value>(&format!(
            "SELECT projectId, count() AS entries FROM {AUDIT_LOG_CH_TABLE} GROUP BY projectId LIMIT 50"
        ))
        .await
        .unwrap_or_default();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "projects": projects })),
    )
        .into_response())
}

async fn pg_admin_health_pg_cluster(
    State(state): State<Arc<PgGovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_require_admin_health(&state, &caller).await?;
    let snap = state
        .store
        .postgres_health_snapshot()
        .await
        .map_err(gov_db_error)?;
    Ok((StatusCode::OK, Json(snap)).into_response())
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

#[derive(Deserialize)]
struct AdminHealthQueryBody {
    query: String,
}

async fn pg_admin_health_query(
    State(state): State<Arc<PgGovernanceApiState>>,
    AxumPath(engine): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<AdminHealthQueryBody>,
) -> Result<Response, Response> {
    caller.master_admin().await?;
    if state.is_billing_enabled {
        return Ok(StatusCode::PAYMENT_REQUIRED.into_response());
    }
    pg_require_instance_health(&state).await?;
    if !matches!(engine.as_str(), "postgres" | "clickhouse") {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    }
    if let Err(reason) = validate_readonly_query(&body.query) {
        return Ok(thrown(StatusCode::BAD_REQUEST, reason));
    }
    match state.store.run_readonly_query(&engine, &body.query).await {
        Ok(rows) => Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "engine": engine, "rows": rows })),
        )
            .into_response()),
        Err(err) => Ok(thrown(StatusCode::BAD_REQUEST, &err)),
    }
}
