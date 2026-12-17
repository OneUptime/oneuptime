//! Streaming Enterprise PostgreSQL & ClickHouse backup engine, off-site storage
//! adapters (Amazon S3, S3-compatible, Google Cloud Storage HMAC, Azure Blob
//! Storage, and local filesystem), schedule calculator, manifest verifier, and
//! retention pruner (`#14401`, `#14407`).

use crate::audit_export::{
    azure_blob_host, encode_uri_component, encode_uri_path, sign_azure_shared_key,
    sign_s3_request_headers,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDateTime, TimeZone, Utc};
use ou_config::EnvSource;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_LENGTH, CONTENT_TYPE};
use reqwest::Body;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;
use uuid::Uuid;

/// Shared display-to-`String` error adapter for I/O and HTTP streams.
fn str_err<E: fmt::Display>(err: E) -> String {
    err.to_string()
}

/// Inserts a header into `headers` when `val` is a valid HTTP header value.
fn insert_header(headers: &mut HeaderMap, name: HeaderName, val: &str) {
    if let Ok(v) = HeaderValue::from_str(val) {
        headers.insert(name, v);
    }
}

/// Inserts a header name/value pair when both parse as valid HTTP header tokens.
fn insert_header_pair(headers: &mut HeaderMap, name: &str, val: &str) {
    if let Ok(hdr_name) = HeaderName::from_bytes(name.as_bytes()) {
        insert_header(headers, hdr_name, val);
    }
}

/// Node `BackupRunStatus.Queued`.
pub const BACKUP_STATUS_QUEUED: &str = "queued";
/// Node `BackupRunStatus.Running`.
pub const BACKUP_STATUS_RUNNING: &str = "running";
/// Node `BackupRunStatus.Succeeded`.
pub const BACKUP_STATUS_SUCCEEDED: &str = "succeeded";
/// Node `BackupRunStatus.Failed`.
pub const BACKUP_STATUS_FAILED: &str = "failed";
/// Node `BackupRunStatus.Cancelled`.
pub const BACKUP_STATUS_CANCELLED: &str = "cancelled";

/// Node `BACKUP_MANIFEST_SCHEMA_VERSION`.
pub const BACKUP_MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Node `BACKUP_MANIFEST_FILE_NAME`.
pub const BACKUP_MANIFEST_FILE_NAME: &str = "manifest.json";
/// Node `BACKUP_POSTGRES_FILE_NAME`.
pub const BACKUP_POSTGRES_FILE_NAME: &str = "postgres.dump";
/// Node `BACKUP_CLICKHOUSE_FOLDER_NAME`.
pub const BACKUP_CLICKHOUSE_FOLDER_NAME: &str = "clickhouse/";
/// Node `BACKUP_POSTGRES_FORMAT`.
pub const BACKUP_POSTGRES_FORMAT: &str = "pg_dump-custom";
/// Node `BACKUP_DEFAULT_FOLDER`.
pub const BACKUP_DEFAULT_FOLDER: &str = "oneuptime/backups/";
/// Node `GOOGLE_CLOUD_STORAGE_S3_ENDPOINT`.
pub const GOOGLE_CLOUD_STORAGE_S3_ENDPOINT: &str = "https://storage.googleapis.com";
/// Node `STALE_RUN_AFTER_IN_MS` in seconds (`3` minutes).
pub const BACKUP_STALE_RUN_SECS: i64 = 180;
/// Node `BACKUP_RETRY_DELAY_IN_MS` in seconds (`10` minutes).
pub const BACKUP_RETRY_DELAY_SECS: i64 = 600;
/// Node `BACKUP_LICENSE_REQUIRED_MESSAGE`.
pub const BACKUP_LICENSE_REQUIRED_MESSAGE: &str =
    "Backups need an Enterprise license that includes backups. Restoring and deleting backups still work.";

fn cfg_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Normalizes a backup destination folder prefix (defaults to `oneuptime/backups/`).
pub fn normalize_backup_folder(raw: Option<&str>) -> String {
    let base = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(BACKUP_DEFAULT_FOLDER);
    let stripped = base.trim_start_matches('/');
    if stripped.ends_with('/') {
        stripped.to_string()
    } else {
        format!("{stripped}/")
    }
}

// ============================================================================
// Schedule & Naming Helpers (BackupSchedule.ts & BackupManifest.ts)
// ============================================================================

/// Parses `"HH:MM"` (24-hour UTC) into `(hour, minute)` (`parseBackupTimeOfDay`).
pub fn parse_backup_time_of_day(value: Option<&str>) -> Option<(u32, u32)> {
    let raw = value?.trim();
    let (h_str, m_str) = raw.split_once(':')?;
    if h_str.is_empty()
        || h_str.len() > 2
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hours: u32 = h_str.parse().ok()?;
    let minutes: u32 = m_str.parse().ok()?;
    (hours <= 23 && minutes <= 59).then_some((hours, minutes))
}

/// Computes the next UTC backup timestamp strictly after `after` matching Node's `getNextBackupAt`.
pub fn compute_next_backup_at(
    frequency: Option<&str>,
    time_of_day: Option<&str>,
    day_of_week: Option<i32>,
    after: DateTime<Utc>,
) -> DateTime<Utc> {
    let (hours, minutes) = parse_backup_time_of_day(time_of_day).unwrap_or((2, 0));
    let day_start = Utc
        .with_ymd_and_hms(after.year(), after.month(), after.day(), 0, 0, 0)
        .single()
        .unwrap_or(after);
    let anchor = day_start
        + ChronoDuration::hours(i64::from(hours))
        + ChronoDuration::minutes(i64::from(minutes));
    let freq = frequency.unwrap_or("daily").trim();
    let interval_hours: Option<i64> = match freq {
        "every-hour" | "hourly" => Some(1),
        "every-6-hours" | "6h" => Some(6),
        "every-12-hours" | "12h" => Some(12),
        _ => None,
    };
    if let Some(h) = interval_hours {
        let interval_secs = h * 3600;
        let diff_secs = (after - anchor).num_seconds();
        let steps = diff_secs.div_euclid(interval_secs) + 1;
        return anchor + ChronoDuration::seconds(steps * interval_secs);
    }
    if freq == "weekly" {
        let target_dow = day_of_week.filter(|d| (0..=6).contains(d)).unwrap_or(0);
        let after_dow = i32::try_from(after.weekday().num_days_from_sunday()).unwrap_or(0);
        let days_ahead = i64::from((target_dow - after_dow + 7) % 7);
        let mut candidate = anchor + ChronoDuration::days(days_ahead);
        if candidate <= after {
            candidate += ChronoDuration::days(7);
        }
        return candidate;
    }
    if anchor <= after {
        anchor + ChronoDuration::days(1)
    } else {
        anchor
    }
}

/// Computes the next weekly restore drill timestamp strictly after `after` (`getNextRestoreDrillAt`).
pub fn compute_next_drill_at(
    time_of_day: Option<&str>,
    day_of_week: Option<i32>,
    after: DateTime<Utc>,
) -> DateTime<Utc> {
    compute_next_backup_at(Some("weekly"), time_of_day, day_of_week, after)
}

/// Formats Node's backup folder name: `YYYYMMDDTHHMMSSZ-<first8hex>` (`getBackupName`).
pub fn format_backup_name(started_at: DateTime<Utc>, run_id: Uuid) -> String {
    let stamp = started_at.format("%Y%m%dT%H%M%SZ");
    let id_hex: String = run_id.simple().to_string().chars().take(8).collect();
    format!("{stamp}-{id_hex}")
}

/// Returns `true` iff `value` matches `YYYYMMDDTHHMMSSZ-<8 lowercase alnum>` (`isBackupName`).
pub fn is_backup_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 25 || bytes[8] != b'T' || bytes[15] != b'Z' || bytes[16] != b'-' {
        return false;
    }
    bytes[..15]
        .iter()
        .enumerate()
        .all(|(i, &b)| i == 8 || b.is_ascii_digit())
        && bytes[17..]
            .iter()
            .all(|&b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

/// Selects expired backup folder names strictly older than `retention_days`, always keeping
/// at least the newest backup so retention never deletes the sole copy.
pub fn select_expired_backup_names(
    names: &[String],
    retention_days: i64,
    now: DateTime<Utc>,
) -> Vec<String> {
    let keep_days = retention_days.clamp(1, 3650);
    let cutoff = now - ChronoDuration::days(keep_days);
    let mut dated: Vec<(DateTime<Utc>, &str)> = names
        .iter()
        .filter(|n| is_backup_name(n))
        .filter_map(|n| {
            let dt = NaiveDateTime::parse_from_str(&n[..16], "%Y%m%dT%H%M%SZ").ok()?;
            Some((dt.and_utc(), n.as_str()))
        })
        .collect();
    dated.sort_by_key(|(dt, _)| *dt);
    if dated.len() <= 1 {
        return Vec::new();
    }
    // Always preserve the newest backup (`dated.last()`).
    dated[..dated.len() - 1]
        .iter()
        .filter(|(dt, _)| *dt < cutoff)
        .map(|(_, name)| (*name).to_string())
        .collect()
}

// ============================================================================
// Streaming pg_dump, TOC verification, and safe pg_restore
// ============================================================================

/// Streams `pg_dump --format=custom --no-owner --no-privileges` directly to `dest_path`
/// without buffering the archive in RAM, returning `(size_in_bytes, sha256_hex)`.
pub async fn stream_pg_dump_to_file(
    pg_dump_bin: &Path,
    dest_path: &Path,
    env_vars: &[(&str, String)],
) -> Result<(u64, String), String> {
    let mut cmd = tokio::process::Command::new(pg_dump_bin);
    // A run stopped (cancelled, or its worker shutting down) stops the tool with it.
    cmd.kill_on_drop(true);
    cmd.env_clear();
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    cmd.args(["--format=custom", "--no-owner", "--no-privileges"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{}: {e}", pg_dump_bin.display()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("Failed to capture pg_dump stdout pipe")
        .map_err(str_err)?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or("Failed to capture pg_dump stderr pipe")
        .map_err(str_err)?;

    let mut out_file = tokio::fs::File::create(dest_path).await.map_err(str_err)?;

    let copy_fut = async {
        let mut hasher = Sha256::new();
        let mut total_bytes = 0u64;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = stdout.read(&mut buf).await.map_err(str_err)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out_file.write_all(&buf[..n]).await.map_err(str_err)?;
            total_bytes += n as u64;
        }
        out_file.flush().await.map_err(str_err)?;
        Ok::<(u64, String), String>((total_bytes, hex::encode(hasher.finalize())))
    };

    let stderr_fut = async {
        let mut err_bytes = Vec::new();
        let _ = stderr.read_to_end(&mut err_bytes).await;
        String::from_utf8_lossy(&err_bytes).into_owned()
    };

    let (copy_res, stderr_text) = tokio::join!(copy_fut, stderr_fut);
    let status = child.wait().await.map_err(str_err)?;

    if !status.success() {
        let _ = tokio::fs::remove_file(dest_path).await;
        let detail = crate::pg_governance::summarize_tool_error(&stderr_text);
        return Err(format!(
            "{} exited with {}: {}",
            pg_dump_bin.display(),
            status,
            detail
        ));
    }

    let (size, sha256) = copy_res?;
    if size == 0 {
        let _ = tokio::fs::remove_file(dest_path).await;
        return Err("pg_dump produced an empty backup archive".to_string());
    }
    Ok((size, sha256))
}

/// Computes `(size_in_bytes, sha256_hex)` of a local file via streaming reads.
pub async fn compute_file_sha256(path: &Path) -> Result<(u64, String), String> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await.map_err(str_err)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Verifies a custom-format PostgreSQL archive via `pg_restore --list`, returning TOC entry count.
pub async fn verify_pg_dump_toc(
    pg_restore_bin: &Path,
    dump_path: &Path,
    env_vars: &[(&str, String)],
) -> Result<usize, String> {
    let dump_str = dump_path.to_string_lossy().into_owned();
    let toc =
        crate::pg_governance::run_postgres_tool(pg_restore_bin, &["--list", &dump_str], env_vars)
            .await?;
    let count = String::from_utf8_lossy(&toc)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with(';'))
        .count();
    if count == 0 {
        return Err(
            "Backup verification failed: pg_restore --list returned zero archive entries"
                .to_string(),
        );
    }
    Ok(count)
}

/// Executes `pg_restore --dbname=<target_db> --clean --if-exists --no-owner --no-privileges <dump_path>`.
/// Always passes `--dbname` (required by PostgreSQL 12+ `pg_restore`).
pub async fn run_pg_restore_to_dbname(
    pg_restore_bin: &Path,
    dump_path: &Path,
    target_db: &str,
    env_vars: &[(&str, String)],
) -> Result<(), String> {
    let db = target_db.trim();
    if db.is_empty() {
        return Err("Target PostgreSQL database name is required for pg_restore".to_string());
    }
    let dump_str = dump_path.to_string_lossy().into_owned();
    let dbname_arg = format!("--dbname={db}");
    let _ = crate::pg_governance::run_postgres_tool(
        pg_restore_bin,
        &[
            &dbname_arg,
            "--clean",
            "--if-exists",
            "--no-owner",
            "--no-privileges",
            &dump_str,
        ],
        env_vars,
    )
    .await?;
    Ok(())
}

// ============================================================================
// ClickHouse Native BACKUP / RESTORE SQL Builder (ClickhouseBackupEngine.ts)
// ============================================================================

/// Escapes a ClickHouse single-quoted string literal.
pub fn clickhouse_string(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

/// Quotes a ClickHouse database or cluster identifier with backticks.
pub fn clickhouse_identifier(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('`', "\\`");
    format!("`{escaped}`")
}

/// Builds the ClickHouse `S3(...)` or `AzureBlobStorage(...)` destination engine clause.
pub fn build_clickhouse_engine_clause(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    folder_key: &str,
) -> Result<String, String> {
    match dest_type {
        "s3" | "s3-compatible" | "google-cloud-storage" => {
            let bucket = cfg_str(config, "bucket")
                .ok_or_else(|| "ClickHouse S3 backup requires `bucket`.".to_string())?;
            let region = cfg_str(config, "region").unwrap_or("us-east-1");
            let access_key = cfg_str(config, "accessKeyId")
                .ok_or_else(|| "ClickHouse S3 backup requires `accessKeyId`.".to_string())?;
            let secret_key = cfg_str(secrets, "secretAccessKey")
                .ok_or_else(|| "ClickHouse S3 backup requires `secretAccessKey`.".to_string())?;
            let key_clean = folder_key.trim_start_matches('/');
            let url = if dest_type == "google-cloud-storage" {
                format!("{GOOGLE_CLOUD_STORAGE_S3_ENDPOINT}/{bucket}/{key_clean}")
            } else if let Some(ep) = cfg_str(config, "endpoint") {
                format!("{}/{bucket}/{key_clean}", ep.trim_end_matches('/'))
            } else {
                format!("https://{bucket}.s3.{region}.amazonaws.com/{key_clean}")
            };
            Ok(format!(
                "S3({}, {}, {})",
                clickhouse_string(&url),
                clickhouse_string(access_key),
                clickhouse_string(secret_key)
            ))
        }
        "azure-blob-storage" => {
            let account = cfg_str(config, "accountName")
                .ok_or_else(|| "ClickHouse Azure backup requires `accountName`.".to_string())?;
            let container = cfg_str(config, "container")
                .ok_or_else(|| "ClickHouse Azure backup requires `container`.".to_string())?;
            let service_url = cfg_str(config, "endpoint")
                .map(|s| s.trim_end_matches('/').to_string())
                .unwrap_or_else(|| {
                    format!(
                        "https://{}",
                        azure_blob_host(account, cfg_str(config, "cloud"))
                    )
                });
            let auth = cfg_str(config, "authentication").unwrap_or("sas");
            let blob_path = folder_key.trim_start_matches('/');
            if auth == "access-key" {
                let account_key = cfg_str(secrets, "accountKey")
                    .ok_or_else(|| "ClickHouse Azure backup requires `accountKey`.".to_string())?;
                Ok(format!(
                    "AzureBlobStorage({}, {}, {}, {}, {})",
                    clickhouse_string(&service_url),
                    clickhouse_string(container),
                    clickhouse_string(blob_path),
                    clickhouse_string(account),
                    clickhouse_string(account_key)
                ))
            } else {
                let sas = cfg_str(secrets, "sasToken")
                    .ok_or_else(|| "ClickHouse Azure backup requires `sasToken`.".to_string())?;
                let full_url = format!("{service_url}?{}", sas.trim_start_matches('?'));
                Ok(format!(
                    "AzureBlobStorage({}, {}, {})",
                    clickhouse_string(&full_url),
                    clickhouse_string(container),
                    clickhouse_string(blob_path)
                ))
            }
        }
        other => Err(format!(
            "ClickHouse native backup is not supported for destination `{other}`."
        )),
    }
}

/// Builds a ClickHouse `BACKUP DATABASE` statement (optionally `ON CLUSTER`).
pub fn build_clickhouse_backup_sql(
    database: &str,
    cluster: Option<&str>,
    engine_clause: &str,
    backup_id: &str,
) -> String {
    let on_cluster = cluster
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| format!(" ON CLUSTER {}", clickhouse_identifier(c)))
        .unwrap_or_default();
    format!(
        "BACKUP DATABASE {}{} TO {} SETTINGS id = {}, async = 0",
        clickhouse_identifier(database),
        on_cluster,
        engine_clause,
        clickhouse_string(backup_id)
    )
}

/// Builds a ClickHouse `RESTORE DATABASE` statement (optionally `ON CLUSTER`).
pub fn build_clickhouse_restore_sql(
    database: &str,
    cluster: Option<&str>,
    engine_clause: &str,
    backup_id: &str,
) -> String {
    let on_cluster = cluster
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| format!(" ON CLUSTER {}", clickhouse_identifier(c)))
        .unwrap_or_default();
    format!(
        "RESTORE DATABASE {}{} FROM {} SETTINGS id = {}, async = 0",
        clickhouse_identifier(database),
        on_cluster,
        engine_clause,
        clickhouse_string(backup_id)
    )
}

/// Builds a Node-compatible `manifest.json` v1 payload (`BackupManifest.ts`).
#[allow(clippy::too_many_arguments)]
pub fn build_backup_manifest(
    run_id: Uuid,
    name: &str,
    trigger: &str,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
    database: &str,
    server_version: &str,
    tool_version: &str,
    pg_size_bytes: u64,
    pg_sha256: &str,
    clickhouse_section: Option<Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "schemaVersion".to_string(),
        json!(BACKUP_MANIFEST_SCHEMA_VERSION),
    );
    obj.insert("backupId".to_string(), json!(run_id.to_string()));
    obj.insert("name".to_string(), json!(name));
    obj.insert("trigger".to_string(), json!(trigger));
    obj.insert("startedAt".to_string(), json!(started_at.to_rfc3339()));
    obj.insert("finishedAt".to_string(), json!(finished_at.to_rfc3339()));
    obj.insert(
        "oneuptimeVersion".to_string(),
        json!(env!("CARGO_PKG_VERSION")),
    );
    obj.insert(
        "postgres".to_string(),
        json!({
            "file": BACKUP_POSTGRES_FILE_NAME,
            "format": BACKUP_POSTGRES_FORMAT,
            "sizeInBytes": pg_size_bytes,
            "sha256": pg_sha256,
            "database": database,
            "serverVersion": server_version,
            "toolVersion": tool_version,
        }),
    );
    if let Some(ch) = clickhouse_section {
        obj.insert("clickhouse".to_string(), ch);
    }
    Value::Object(obj)
}

// ============================================================================
// Streaming Backup Storage Backends (Local, S3 / S3-Compat / GCS-HMAC, Azure)
// ============================================================================

/// Abstraction over off-site and local Enterprise backup storage destinations.
#[async_trait]
pub trait BackupStorageBackend: Send + Sync {
    /// Destination type word (`"s3"`, `"s3-compatible"`, `"google-cloud-storage"`, `"azure-blob-storage"`, `"local"`).
    fn destination_type(&self) -> &str;

    /// Base folder prefix inside the storage destination.
    fn folder_prefix(&self) -> &str;

    /// Human-readable location string for an object or folder key.
    fn display_location(&self, key: &str) -> String;

    /// Verifies read/write/delete access by writing, reading, and deleting a probe object.
    async fn test_access(&self) -> Result<String, String>;

    /// Streams a local file to `key` without loading it into memory, verifying `sha256_hex`.
    async fn put_file(
        &self,
        key: &str,
        local_path: &Path,
        size_in_bytes: u64,
        sha256_hex: &str,
        content_type: &str,
    ) -> Result<(), String>;

    /// Writes a small in-memory object (e.g. `manifest.json`) to `key`.
    async fn put_bytes(&self, key: &str, data: &[u8], content_type: &str) -> Result<(), String>;

    /// Streams `key` directly to `local_path` without buffering in memory, returning bytes written.
    async fn get_to_file(&self, key: &str, local_path: &Path) -> Result<u64, String>;

    /// Reads a small object (e.g. `manifest.json`) from `key`.
    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>, String>;

    /// Lists all object keys starting with `prefix`.
    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, String>;

    /// Deletes all objects starting with `prefix`, returning count deleted.
    async fn delete_prefix(&self, prefix: &str) -> Result<usize, String>;
}

/// Local filesystem backup backend (primarily for tests & local fallback).
#[derive(Debug)]
pub struct LocalBackupStorage {
    base_dir: PathBuf,
}

impl LocalBackupStorage {
    /// Creates a local backup backend rooted at a validated `base_dir`.
    pub fn new(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    fn key_path(&self, key: &str) -> Result<PathBuf, String> {
        let trimmed = key.trim().trim_start_matches('/');
        if trimmed.is_empty() || trimmed.contains('\0') || trimmed.split('/').any(|s| s == "..") {
            return Err("Invalid local backup key".to_string());
        }
        Ok(self.base_dir.join(trimmed))
    }
}

fn collect_files_recursive(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(&path, root, out);
        } else {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[async_trait]
impl BackupStorageBackend for LocalBackupStorage {
    fn destination_type(&self) -> &str {
        "local"
    }

    fn folder_prefix(&self) -> &str {
        ""
    }

    fn display_location(&self, key: &str) -> String {
        self.base_dir
            .join(key.trim_start_matches('/'))
            .to_string_lossy()
            .into_owned()
    }

    async fn test_access(&self) -> Result<String, String> {
        let probe_key = format!(".oneuptime-backup-test-{}", Uuid::new_v4());
        self.put_bytes(&probe_key, b"oneuptime-backup-probe", "text/plain")
            .await?;
        let got = self.get_bytes(&probe_key).await?;
        let _ = self.delete_prefix(&probe_key).await?;
        if got != b"oneuptime-backup-probe" {
            return Err("Backup storage probe verification mismatch".to_string());
        }
        Ok(self.base_dir.to_string_lossy().into_owned())
    }

    async fn put_file(
        &self,
        key: &str,
        local_path: &Path,
        _size_in_bytes: u64,
        _sha256_hex: &str,
        _content_type: &str,
    ) -> Result<(), String> {
        let target = self.key_path(key)?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(str_err)?;
        }
        if target != local_path {
            tokio::fs::copy(local_path, &target)
                .await
                .map_err(str_err)?;
        }
        Ok(())
    }

    async fn put_bytes(&self, key: &str, data: &[u8], _content_type: &str) -> Result<(), String> {
        let target = self.key_path(key)?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(str_err)?;
        }
        tokio::fs::write(&target, data).await.map_err(str_err)
    }

    async fn get_to_file(&self, key: &str, local_path: &Path) -> Result<u64, String> {
        let src = self.key_path(key)?;
        tokio::fs::copy(&src, local_path).await.map_err(str_err)
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>, String> {
        let src = self.key_path(key)?;
        tokio::fs::read(&src).await.map_err(str_err)
    }

    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, String> {
        let mut all = Vec::new();
        collect_files_recursive(&self.base_dir, &self.base_dir, &mut all);
        let clean = prefix.trim_start_matches('/');
        all.retain(|k| k.starts_with(clean));
        all.sort();
        Ok(all)
    }

    async fn delete_prefix(&self, prefix: &str) -> Result<usize, String> {
        let keys = self.list_prefix(prefix).await?;
        let mut deleted = 0usize;
        for key in keys {
            let p = self.key_path(&key)?;
            if p.exists() {
                tokio::fs::remove_file(&p).await.map_err(str_err)?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

/// Streaming S3 / S3-compatible / Google Cloud Storage (HMAC XML API) backup storage backend.
pub struct S3BackupStorage {
    dest_type: String,
    bucket: String,
    region: String,
    endpoint: Option<String>,
    access_key_id: String,
    secret_access_key: String,
    folder: String,
    client: reqwest::Client,
}

impl fmt::Debug for S3BackupStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3BackupStorage")
            .field("dest_type", &self.dest_type)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .field("folder", &self.folder)
            .finish_non_exhaustive()
    }
}

impl S3BackupStorage {
    /// Builds an [`S3BackupStorage`] from destination config & decrypted secrets.
    pub fn from_config(
        dest_type: &str,
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
    ) -> Result<Self, String> {
        let bucket = cfg_str(config, "bucket")
            .ok_or_else(|| "S3 backup destination requires `bucket`.".to_string())?
            .to_string();
        let access_key_id = cfg_str(config, "accessKeyId")
            .ok_or_else(|| "S3 backup destination requires `accessKeyId`.".to_string())?
            .to_string();
        let secret_access_key = cfg_str(secrets, "secretAccessKey")
            .ok_or_else(|| "S3 backup destination requires `secretAccessKey`.".to_string())?
            .to_string();
        let (endpoint, region) = if dest_type == "google-cloud-storage" {
            let ep = cfg_str(config, "endpoint")
                .unwrap_or(GOOGLE_CLOUD_STORAGE_S3_ENDPOINT)
                .trim_end_matches('/')
                .to_string();
            (Some(ep), "auto".to_string())
        } else if dest_type == "s3-compatible" {
            let ep = cfg_str(config, "endpoint")
                .ok_or_else(|| "S3-compatible backup destination requires `endpoint`.".to_string())?
                .trim_end_matches('/')
                .to_string();
            let reg = cfg_str(config, "region").unwrap_or("us-east-1").to_string();
            (Some(ep), reg)
        } else {
            let ep = cfg_str(config, "endpoint").map(|s| s.trim_end_matches('/').to_string());
            let reg = cfg_str(config, "region").unwrap_or("us-east-1").to_string();
            (ep, reg)
        };
        let folder = normalize_backup_folder(cfg_str(config, "folder"));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3600))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(str_err)?;
        Ok(Self {
            dest_type: dest_type.to_string(),
            bucket,
            region,
            endpoint,
            access_key_id,
            secret_access_key,
            folder,
            client,
        })
    }

    fn object_target(&self, key: &str) -> Result<(String, String, String), String> {
        let encoded_key = encode_uri_path(key.trim_start_matches('/'));
        if let Some(ref ep) = self.endpoint {
            let parsed = Url::parse(ep).map_err(|e| format!("Invalid S3 endpoint: {e}"))?;
            let base_path = parsed.path().trim_end_matches('/');
            let uri = if encoded_key.is_empty() {
                format!("{base_path}/{}", self.bucket)
            } else {
                format!("{base_path}/{}/{encoded_key}", self.bucket)
            };
            let host = match parsed.port() {
                Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or_default()),
                None => parsed.host_str().unwrap_or_default().to_string(),
            };
            let url = if encoded_key.is_empty() {
                format!("{ep}/{}", self.bucket)
            } else {
                format!("{ep}/{}/{encoded_key}", self.bucket)
            };
            Ok((url, uri, host))
        } else {
            let host = format!("{}.s3.{}.amazonaws.com", self.bucket, self.region);
            let uri = format!("/{encoded_key}");
            Ok((format!("https://{host}{uri}"), uri, host))
        }
    }

    fn signed_headers(
        &self,
        method: &str,
        canonical_uri: &str,
        canonical_query: &str,
        host: &str,
        payload_sha256: &str,
    ) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (k, v) in sign_s3_request_headers(
            method,
            canonical_uri,
            canonical_query,
            host,
            &self.region,
            &self.access_key_id,
            &self.secret_access_key,
            payload_sha256,
            Utc::now(),
        ) {
            insert_header_pair(&mut headers, &k, &v);
        }
        headers
    }
}

/// Extracts `<Key>...</Key>` entries from S3 `ListObjectsV2` XML responses.
pub fn parse_s3_list_keys_xml(xml: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Key>") {
        let after = &rest[start + 5..];
        let Some(end) = after.find("</Key>") else {
            break;
        };
        keys.push(after[..end].to_string());
        rest = &after[end + 6..];
    }
    keys
}

/// Extracts `<Name>...</Name>` entries from Azure Blob Storage container list XML responses.
pub fn parse_azure_list_blobs_xml(xml: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Name>") {
        let after = &rest[start + 6..];
        let Some(end) = after.find("</Name>") else {
            break;
        };
        names.push(after[..end].to_string());
        rest = &after[end + 7..];
    }
    names
}

const EMPTY_SHA256_HEX: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

#[async_trait]
impl BackupStorageBackend for S3BackupStorage {
    fn destination_type(&self) -> &str {
        &self.dest_type
    }

    fn folder_prefix(&self) -> &str {
        &self.folder
    }

    fn display_location(&self, key: &str) -> String {
        format!("s3://{}/{}", self.bucket, key.trim_start_matches('/'))
    }

    async fn test_access(&self) -> Result<String, String> {
        let probe_key = format!("{}.oneuptime-backup-test-{}", self.folder, Uuid::new_v4());
        self.put_bytes(&probe_key, b"oneuptime-backup-probe", "text/plain")
            .await?;
        let got = self.get_bytes(&probe_key).await?;
        let _ = self.delete_prefix(&probe_key).await?;
        if got != b"oneuptime-backup-probe" {
            return Err("S3 backup storage probe verification mismatch".to_string());
        }
        Ok(self.display_location(&self.folder))
    }

    async fn put_file(
        &self,
        key: &str,
        local_path: &Path,
        size_in_bytes: u64,
        sha256_hex: &str,
        content_type: &str,
    ) -> Result<(), String> {
        let (url, uri, host) = self.object_target(key)?;
        let mut headers = self.signed_headers("PUT", &uri, "", &host, sha256_hex);
        insert_header(&mut headers, CONTENT_TYPE, content_type);
        headers.insert(CONTENT_LENGTH, HeaderValue::from(size_in_bytes));
        let file = tokio::fs::File::open(local_path).await.map_err(str_err)?;
        let resp = self
            .client
            .put(&url)
            .headers(headers)
            .body(Body::from(file))
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("S3 backup upload failed (HTTP {status}): {text}"));
        }
        Ok(())
    }

    async fn put_bytes(&self, key: &str, data: &[u8], content_type: &str) -> Result<(), String> {
        let (url, uri, host) = self.object_target(key)?;
        let sha256 = hex::encode(Sha256::digest(data));
        let mut headers = self.signed_headers("PUT", &uri, "", &host, &sha256);
        insert_header(&mut headers, CONTENT_TYPE, content_type);
        let resp = self
            .client
            .put(&url)
            .headers(headers)
            .body(data.to_vec())
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("S3 put object failed (HTTP {status}): {text}"));
        }
        Ok(())
    }

    async fn get_to_file(&self, key: &str, local_path: &Path) -> Result<u64, String> {
        let (url, uri, host) = self.object_target(key)?;
        let headers = self.signed_headers("GET", &uri, "", &host, EMPTY_SHA256_HEX);
        let mut resp = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("S3 download failed (HTTP {status}): {text}"));
        }
        let mut out = tokio::fs::File::create(local_path).await.map_err(str_err)?;
        let mut written = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(str_err)? {
            out.write_all(&chunk).await.map_err(str_err)?;
            written += chunk.len() as u64;
        }
        out.flush().await.map_err(str_err)?;
        Ok(written)
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>, String> {
        let (url, uri, host) = self.object_target(key)?;
        let headers = self.signed_headers("GET", &uri, "", &host, EMPTY_SHA256_HEX);
        let resp = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("S3 get object failed (HTTP {status}): {text}"));
        }
        resp.bytes().await.map(|b| b.to_vec()).map_err(str_err)
    }

    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, String> {
        let (base_url, uri, host) = self.object_target("")?;
        let query = format!("list-type=2&prefix={}", encode_uri_component(prefix));
        let headers = self.signed_headers("GET", &uri, &query, &host, EMPTY_SHA256_HEX);
        let url = format!("{base_url}?{query}");
        let resp = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("S3 list objects failed (HTTP {status}): {text}"));
        }
        let xml = resp.text().await.map_err(str_err)?;
        Ok(parse_s3_list_keys_xml(&xml))
    }

    async fn delete_prefix(&self, prefix: &str) -> Result<usize, String> {
        let keys = self.list_prefix(prefix).await?;
        let to_delete = if keys.is_empty() && !prefix.ends_with('/') {
            vec![prefix.to_string()]
        } else {
            keys
        };
        let mut deleted = 0usize;
        for key in to_delete {
            let (url, uri, host) = self.object_target(&key)?;
            let headers = self.signed_headers("DELETE", &uri, "", &host, EMPTY_SHA256_HEX);
            let resp = self
                .client
                .delete(&url)
                .headers(headers)
                .send()
                .await
                .map_err(str_err)?;
            if resp.status().is_success() || resp.status().as_u16() == 404 {
                deleted += 1;
            } else {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(format!("S3 delete object failed (HTTP {status}): {text}"));
            }
        }
        Ok(deleted)
    }
}

/// Streaming Azure Blob Storage backup backend (SAS token or SharedKey HMAC-SHA256).
pub struct AzureBackupStorage {
    account_name: String,
    container: String,
    base_url: String,
    auth: String,
    sas_token: Option<String>,
    account_key: Option<String>,
    folder: String,
    client: reqwest::Client,
}

impl fmt::Debug for AzureBackupStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AzureBackupStorage")
            .field("account_name", &self.account_name)
            .field("container", &self.container)
            .field("auth", &self.auth)
            .field("folder", &self.folder)
            .finish_non_exhaustive()
    }
}

impl AzureBackupStorage {
    /// Builds an [`AzureBackupStorage`] from destination config & decrypted secrets.
    pub fn from_config(
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
    ) -> Result<Self, String> {
        let account_name = cfg_str(config, "accountName")
            .ok_or_else(|| "Azure backup destination requires `accountName`.".to_string())?
            .to_string();
        let container = cfg_str(config, "container")
            .ok_or_else(|| "Azure backup destination requires `container`.".to_string())?
            .to_string();
        let auth = cfg_str(config, "authentication")
            .unwrap_or("sas")
            .to_string();
        let sas_token = cfg_str(secrets, "sasToken").map(|s| s.trim_start_matches('?').to_string());
        let account_key = cfg_str(secrets, "accountKey").map(str::to_string);
        if auth == "access-key" && account_key.is_none() {
            return Err("Azure backup destination requires `accountKey`.".to_string());
        }
        if auth != "access-key" && sas_token.is_none() {
            return Err("Azure backup destination requires `sasToken`.".to_string());
        }
        let base_url = cfg_str(config, "endpoint")
            .map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_else(|| {
                format!(
                    "https://{}",
                    azure_blob_host(&account_name, cfg_str(config, "cloud"))
                )
            });
        let folder = normalize_backup_folder(cfg_str(config, "folder"));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3600))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(str_err)?;
        Ok(Self {
            account_name,
            container,
            base_url,
            auth,
            sas_token,
            account_key,
            folder,
            client,
        })
    }

    fn build_request_url_and_headers(
        &self,
        method: &str,
        key: Option<&str>,
        extra_query: Option<&str>,
        content_length: Option<u64>,
        content_type: &str,
        is_block_blob_put: bool,
    ) -> Result<(String, HeaderMap), String> {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("x-ms-version"),
            HeaderValue::from_static("2022-11-02"),
        );
        if is_block_blob_put {
            headers.insert(
                HeaderName::from_static("x-ms-blob-type"),
                HeaderValue::from_static("BlockBlob"),
            );
        }
        if !content_type.is_empty() {
            insert_header(&mut headers, CONTENT_TYPE, content_type);
        }
        if let Some(len) = content_length {
            headers.insert(CONTENT_LENGTH, HeaderValue::from(len));
        }
        let path_part = match key {
            Some(k) => format!(
                "{}/{}",
                self.container,
                encode_uri_path(k.trim_start_matches('/'))
            ),
            None => self.container.clone(),
        };
        let url = if self.auth == "access-key" {
            let x_ms_date = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
            insert_header(
                &mut headers,
                HeaderName::from_static("x-ms-date"),
                &x_ms_date,
            );
            let mut ms_headers: Vec<(&str, &str)> =
                vec![("x-ms-date", &x_ms_date), ("x-ms-version", "2022-11-02")];
            if is_block_blob_put {
                ms_headers.push(("x-ms-blob-type", "BlockBlob"));
            }
            let mut canonical_res = format!("/{}/{}", self.account_name, path_part);
            if let Some(q) = extra_query {
                let mut pairs: Vec<(&str, &str)> =
                    q.split('&').filter_map(|p| p.split_once('=')).collect();
                pairs.sort_by_key(|(k, _)| *k);
                for (k, v) in pairs {
                    canonical_res.push('\n');
                    canonical_res.push_str(k);
                    canonical_res.push(':');
                    canonical_res.push_str(v);
                }
            }
            let auth_hdr = sign_azure_shared_key(
                method,
                &self.account_name,
                self.account_key.as_deref().unwrap_or_default(),
                &canonical_res,
                content_length,
                content_type,
                &ms_headers,
            )?;
            insert_header(
                &mut headers,
                HeaderName::from_static("authorization"),
                &auth_hdr,
            );
            match extra_query {
                Some(q) => format!("{}/{path_part}?{q}", self.base_url),
                None => format!("{}/{path_part}", self.base_url),
            }
        } else {
            let sas = self.sas_token.as_deref().unwrap_or_default();
            match extra_query {
                Some(q) => format!("{}/{path_part}?{q}&{sas}", self.base_url),
                None => format!("{}/{path_part}?{sas}", self.base_url),
            }
        };
        Ok((url, headers))
    }
}

#[async_trait]
impl BackupStorageBackend for AzureBackupStorage {
    fn destination_type(&self) -> &str {
        "azure-blob-storage"
    }

    fn folder_prefix(&self) -> &str {
        &self.folder
    }

    fn display_location(&self, key: &str) -> String {
        format!(
            "azure://{}/{}/{}",
            self.account_name,
            self.container,
            key.trim_start_matches('/')
        )
    }

    async fn test_access(&self) -> Result<String, String> {
        let probe_key = format!("{}.oneuptime-backup-test-{}", self.folder, Uuid::new_v4());
        self.put_bytes(&probe_key, b"oneuptime-backup-probe", "text/plain")
            .await?;
        let got = self.get_bytes(&probe_key).await?;
        let _ = self.delete_prefix(&probe_key).await?;
        if got != b"oneuptime-backup-probe" {
            return Err("Azure backup storage probe verification mismatch".to_string());
        }
        Ok(self.display_location(&self.folder))
    }

    async fn put_file(
        &self,
        key: &str,
        local_path: &Path,
        size_in_bytes: u64,
        _sha256_hex: &str,
        content_type: &str,
    ) -> Result<(), String> {
        let (url, headers) = self.build_request_url_and_headers(
            "PUT",
            Some(key),
            None,
            Some(size_in_bytes),
            content_type,
            true,
        )?;
        let file = tokio::fs::File::open(local_path).await.map_err(str_err)?;
        let resp = self
            .client
            .put(&url)
            .headers(headers)
            .body(Body::from(file))
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Azure backup upload failed (HTTP {status}): {text}"
            ));
        }
        Ok(())
    }

    async fn put_bytes(&self, key: &str, data: &[u8], content_type: &str) -> Result<(), String> {
        let (url, headers) = self.build_request_url_and_headers(
            "PUT",
            Some(key),
            None,
            Some(data.len() as u64),
            content_type,
            true,
        )?;
        let resp = self
            .client
            .put(&url)
            .headers(headers)
            .body(data.to_vec())
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Azure put blob failed (HTTP {status}): {text}"));
        }
        Ok(())
    }

    async fn get_to_file(&self, key: &str, local_path: &Path) -> Result<u64, String> {
        let (url, headers) =
            self.build_request_url_and_headers("GET", Some(key), None, None, "", false)?;
        let mut resp = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Azure download failed (HTTP {status}): {text}"));
        }
        let mut out = tokio::fs::File::create(local_path).await.map_err(str_err)?;
        let mut written = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(str_err)? {
            out.write_all(&chunk).await.map_err(str_err)?;
            written += chunk.len() as u64;
        }
        out.flush().await.map_err(str_err)?;
        Ok(written)
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>, String> {
        let (url, headers) =
            self.build_request_url_and_headers("GET", Some(key), None, None, "", false)?;
        let resp = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Azure get blob failed (HTTP {status}): {text}"));
        }
        resp.bytes().await.map(|b| b.to_vec()).map_err(str_err)
    }

    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, String> {
        let query = format!(
            "comp=list&prefix={}&restype=container",
            encode_uri_component(prefix)
        );
        let (url, headers) =
            self.build_request_url_and_headers("GET", None, Some(&query), None, "", false)?;
        let resp = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(str_err)?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Azure list blobs failed (HTTP {status}): {text}"));
        }
        let xml = resp.text().await.map_err(str_err)?;
        Ok(parse_azure_list_blobs_xml(&xml))
    }

    async fn delete_prefix(&self, prefix: &str) -> Result<usize, String> {
        let keys = self.list_prefix(prefix).await?;
        let to_delete = if keys.is_empty() && !prefix.ends_with('/') {
            vec![prefix.to_string()]
        } else {
            keys
        };
        let mut deleted = 0usize;
        for key in to_delete {
            let (url, headers) =
                self.build_request_url_and_headers("DELETE", Some(&key), None, None, "", false)?;
            let resp = self
                .client
                .delete(&url)
                .headers(headers)
                .send()
                .await
                .map_err(str_err)?;
            if resp.status().is_success() || resp.status().as_u16() == 404 {
                deleted += 1;
            } else {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(format!("Azure delete blob failed (HTTP {status}): {text}"));
            }
        }
        Ok(deleted)
    }
}

/// Builds the concrete [`BackupStorageBackend`] for a `BackupSetting` row.
pub fn build_backup_storage_backend(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    env: &EnvSource,
) -> Result<Box<dyn BackupStorageBackend>, String> {
    match dest_type {
        "s3" | "s3-compatible" | "google-cloud-storage" => Ok(Box::new(
            S3BackupStorage::from_config(dest_type, config, secrets)?,
        )),
        "azure-blob-storage" => Ok(Box::new(AzureBackupStorage::from_config(config, secrets)?)),
        "local" => {
            let path = cfg_str(config, "path");
            let dir = crate::pg_governance::resolve_backup_storage_dir(path, env)?;
            Ok(Box::new(LocalBackupStorage::new(dir)))
        }
        other => Err(format!("Unsupported backup destination type `{other}`.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path as AxumPath, Query, State};
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;
    use bytes::Bytes;
    use parking_lot::RwLock;
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[test]
    fn schedule_naming_retention_and_clickhouse_sql() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(parse_backup_time_of_day(Some("02:30")), Some((2, 30)));
        assert_eq!(parse_backup_time_of_day(Some("24:00")), None);
        assert_eq!(parse_backup_time_of_day(Some("2:5")), None);
        assert_eq!(parse_backup_time_of_day(Some("bad")), None);
        assert_eq!(parse_backup_time_of_day(None), None);

        let now = Utc
            .with_ymd_and_hms(2026, 5, 10, 10, 15, 0)
            .single()
            .ok_or("valid datetime")?;
        let next_h = compute_next_backup_at(Some("every-hour"), Some("02:30"), None, now);
        assert_eq!(
            next_h,
            Utc.with_ymd_and_hms(2026, 5, 10, 10, 30, 0)
                .single()
                .unwrap_or(now)
        );
        let next_6h = compute_next_backup_at(Some("every-6-hours"), Some("02:00"), None, now);
        assert_eq!(
            next_6h,
            Utc.with_ymd_and_hms(2026, 5, 10, 14, 0, 0)
                .single()
                .unwrap_or(now)
        );
        let next_12h = compute_next_backup_at(Some("every-12-hours"), Some("02:00"), None, now);
        assert_eq!(
            next_12h,
            Utc.with_ymd_and_hms(2026, 5, 10, 14, 0, 0)
                .single()
                .unwrap_or(now)
        );
        let next_daily_future = compute_next_backup_at(Some("daily"), Some("15:00"), None, now);
        assert_eq!(
            next_daily_future,
            Utc.with_ymd_and_hms(2026, 5, 10, 15, 0, 0)
                .single()
                .unwrap_or(now)
        );
        let next_daily_past = compute_next_backup_at(Some("daily"), Some("02:00"), None, now);
        assert_eq!(
            next_daily_past,
            Utc.with_ymd_and_hms(2026, 5, 11, 2, 0, 0)
                .single()
                .unwrap_or(now)
        );
        // 2026-05-10 is a Sunday (dow 0); weekly Sunday 02:00 rolls forward 7 days.
        let next_weekly = compute_next_backup_at(Some("weekly"), Some("02:00"), Some(0), now);
        assert_eq!(
            next_weekly,
            Utc.with_ymd_and_hms(2026, 5, 17, 2, 0, 0)
                .single()
                .unwrap_or(now)
        );
        let next_drill = compute_next_drill_at(Some("15:00"), Some(0), now);
        assert_eq!(
            next_drill,
            Utc.with_ymd_and_hms(2026, 5, 10, 15, 0, 0)
                .single()
                .unwrap_or(now)
        );

        let id = Uuid::parse_str("3f2a9c1b-0000-4000-8000-000000000001").unwrap_or_default();
        let name = format_backup_name(now, id);
        assert_eq!(name, "20260510T101500Z-3f2a9c1b");
        assert!(is_backup_name(&name));
        assert!(!is_backup_name("short"));
        assert!(!is_backup_name("20260510X101500Z-3f2a9c1b"));

        let old1 = "20260101T000000Z-aaaaaaaa".to_string();
        let old2 = "20260201T000000Z-bbbbbbbb".to_string();
        let recent = "20260509T000000Z-cccccccc".to_string();
        assert!(select_expired_backup_names(std::slice::from_ref(&old1), 30, now).is_empty());
        assert_eq!(
            select_expired_backup_names(&[old2.clone(), old1.clone(), recent.clone()], 30, now),
            vec![old1, old2]
        );

        assert_eq!(normalize_backup_folder(None), BACKUP_DEFAULT_FOLDER);
        assert_eq!(normalize_backup_folder(Some("/custom/dir")), "custom/dir/");
        assert_eq!(normalize_backup_folder(Some("custom/dir/")), "custom/dir/");

        // ClickHouse SQL builders & engine clauses.
        assert_eq!(clickhouse_string("a'b\\c"), "'a\\'b\\\\c'");
        assert_eq!(clickhouse_identifier("one`db"), "`one\\`db`");
        let s3_cfg: Map<String, Value> = serde_json::from_value(json!({
            "bucket": "bk",
            "region": "us-west-2",
            "accessKeyId": "AKIA"
        }))
        .unwrap_or_default();
        let s3_sec: Map<String, Value> =
            serde_json::from_value(json!({"secretAccessKey": "SEC"})).unwrap_or_default();
        let s3_eng = build_clickhouse_engine_clause("s3", &s3_cfg, &s3_sec, "f/clickhouse/")
            .unwrap_or_default();
        assert!(s3_eng.contains("https://bk.s3.us-west-2.amazonaws.com/f/clickhouse/"));
        let gcs_eng =
            build_clickhouse_engine_clause("google-cloud-storage", &s3_cfg, &s3_sec, "f/ch/")
                .unwrap_or_default();
        assert!(gcs_eng.contains(GOOGLE_CLOUD_STORAGE_S3_ENDPOINT));
        let mut s3c_cfg = s3_cfg.clone();
        s3c_cfg.insert("endpoint".to_string(), json!("https://minio.local:9000/"));
        let s3c_eng = build_clickhouse_engine_clause("s3-compatible", &s3c_cfg, &s3_sec, "f/ch/")
            .unwrap_or_default();
        assert!(s3c_eng.contains("https://minio.local:9000/bk/f/ch/"));

        let az_sas_cfg: Map<String, Value> = serde_json::from_value(json!({
            "accountName": "acct",
            "container": "cont",
            "authentication": "sas"
        }))
        .unwrap_or_default();
        let az_sas_sec: Map<String, Value> =
            serde_json::from_value(json!({"sasToken": "?sv=1"})).unwrap_or_default();
        let az_sas_eng =
            build_clickhouse_engine_clause("azure-blob-storage", &az_sas_cfg, &az_sas_sec, "f/ch/")
                .unwrap_or_default();
        assert!(az_sas_eng.contains("AzureBlobStorage('https://acct.blob.core.windows.net?sv=1'"));

        let az_key_cfg: Map<String, Value> = serde_json::from_value(json!({
            "accountName": "acct",
            "container": "cont",
            "authentication": "access-key"
        }))
        .unwrap_or_default();
        let az_key_sec: Map<String, Value> =
            serde_json::from_value(json!({"accountKey": "KEY=="})).unwrap_or_default();
        let az_key_eng =
            build_clickhouse_engine_clause("azure-blob-storage", &az_key_cfg, &az_key_sec, "f/ch/")
                .unwrap_or_default();
        assert!(az_key_eng.contains("'KEY=='"));
        let mut az_ep_cfg = az_key_cfg.clone();
        az_ep_cfg.insert("endpoint".to_string(), json!("https://azurite.local/"));
        let az_ep_eng =
            build_clickhouse_engine_clause("azure-blob-storage", &az_ep_cfg, &az_key_sec, "f/ch/")?;
        assert!(az_ep_eng.contains("https://azurite.local"));
        assert!(build_clickhouse_engine_clause("s3", &Map::new(), &s3_sec, "f").is_err());
        assert!(build_clickhouse_engine_clause(
            "s3",
            &serde_json::from_value(json!({"bucket": "bk"}))?,
            &s3_sec,
            "f"
        )
        .is_err());
        assert!(build_clickhouse_engine_clause("s3", &s3_cfg, &Map::new(), "f").is_err());
        assert!(build_clickhouse_engine_clause(
            "azure-blob-storage",
            &Map::new(),
            &az_sas_sec,
            "f"
        )
        .is_err());
        assert!(build_clickhouse_engine_clause(
            "azure-blob-storage",
            &serde_json::from_value(json!({"accountName": "acct"}))?,
            &az_sas_sec,
            "f"
        )
        .is_err());
        assert!(build_clickhouse_engine_clause(
            "azure-blob-storage",
            &az_key_cfg,
            &Map::new(),
            "f"
        )
        .is_err());
        assert!(build_clickhouse_engine_clause(
            "azure-blob-storage",
            &az_sas_cfg,
            &Map::new(),
            "f"
        )
        .is_err());
        assert!(build_clickhouse_engine_clause("local", &Map::new(), &Map::new(), "f").is_err());

        let bk_sql = build_clickhouse_backup_sql("oneuptime", Some("default"), &s3_eng, "bk-1");
        assert!(bk_sql.contains("BACKUP DATABASE `oneuptime` ON CLUSTER `default` TO"));
        let rs_sql = build_clickhouse_restore_sql("oneuptime", None, &s3_eng, "bk-1");
        assert!(rs_sql.contains("RESTORE DATABASE `oneuptime` FROM"));
        let rs_cluster_sql =
            build_clickhouse_restore_sql("oneuptime", Some("default"), &s3_eng, "bk-1");
        assert!(rs_cluster_sql.contains("ON CLUSTER `default`"));

        let manifest = build_backup_manifest(
            id,
            &name,
            "manual",
            now,
            now,
            "oneuptime",
            "16.4",
            "16.4",
            1024,
            &"a".repeat(64),
            Some(
                json!({"folder": "clickhouse/", "database": "oneuptime", "serverVersion": "24", "sizeInBytes": 10, "fileCount": 1}),
            ),
        );
        assert_eq!(manifest["schemaVersion"], 1);
        assert_eq!(manifest["postgres"]["format"], BACKUP_POSTGRES_FORMAT);
        assert!(manifest["clickhouse"].is_object());
        let manifest_no_ch = build_backup_manifest(
            id,
            &name,
            "manual",
            now,
            now,
            "oneuptime",
            "16.4",
            "16.4",
            1024,
            &"a".repeat(64),
            None,
        );
        assert!(manifest_no_ch.get("clickhouse").is_none());
        let mut h = HeaderMap::new();
        insert_header_pair(&mut h, "", "x");
        insert_header(&mut h, CONTENT_TYPE, "bad\nvalue");
        assert!(h.is_empty());
        assert_eq!(
            parse_s3_list_keys_xml("<List><Contents><Key>a/b</Key></Contents><Key>unclosed"),
            vec!["a/b".to_string()]
        );
        assert_eq!(
            parse_azure_list_blobs_xml("<Blobs><Blob><Name>x/y</Name></Blob><Name>unclosed"),
            vec!["x/y".to_string()]
        );
        Ok(())
    }

    #[tokio::test]
    async fn streaming_dump_verify_restore_and_all_storage_backends(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::TempDir::new()?;
        let pg_dump = tmp.path().join("pg_dump");
        let pg_restore = tmp.path().join("pg_restore");
        let dump_script = r#"#!/bin/sh
if [ "$PGDATABASE" = "fail_db" ]; then echo "pg_dump: error: denied" >&2; exit 2; fi
if [ "$PGDATABASE" = "empty_db" ]; then exit 0; fi
printf "PGDMP-STREAM-BYTES-1234567890"
"#;
        let restore_script = r#"#!/bin/sh
if [ "$1" = "--list" ]; then
  if [ "$PGDATABASE" = "empty_toc" ]; then echo "; comment only"; exit 0; fi
  echo "; TOC"
  echo "1; TABLE public Project"
  exit 0
fi
has_db=0
for arg in "$@"; do
  case "$arg" in --dbname=*) has_db=1 ;; esac
done
if [ "$has_db" -ne 1 ]; then echo "pg_restore: error: missing --dbname" >&2; exit 1; fi
exit 0
"#;
        assert!(std::fs::write(&pg_dump, dump_script).is_ok());
        assert!(std::fs::write(&pg_restore, restore_script).is_ok());
        assert!(std::fs::set_permissions(&pg_dump, std::fs::Permissions::from_mode(0o755)).is_ok());
        assert!(
            std::fs::set_permissions(&pg_restore, std::fs::Permissions::from_mode(0o755)).is_ok()
        );

        let dump_file = tmp.path().join("out.dump");
        let ok_env = vec![("PGDATABASE", "oneuptime".to_string())];
        let streamed = stream_pg_dump_to_file(&pg_dump, &dump_file, &ok_env).await;
        assert!(streamed.is_ok());
        let (size, sha) = streamed.unwrap_or((0, String::new()));
        assert!(size > 0);
        assert_eq!(sha.len(), 64);
        assert_eq!(
            compute_file_sha256(&dump_file).await.ok(),
            Some((size, sha.clone()))
        );
        assert!(compute_file_sha256(&tmp.path().join("nope")).await.is_err());

        let toc = verify_pg_dump_toc(&pg_restore, &dump_file, &ok_env).await;
        assert_eq!(toc.ok(), Some(1));
        assert!(verify_pg_dump_toc(
            &pg_restore,
            &dump_file,
            &[("PGDATABASE", "empty_toc".to_string())]
        )
        .await
        .is_err());
        assert!(
            run_pg_restore_to_dbname(&pg_restore, &dump_file, "oneuptime", &ok_env)
                .await
                .is_ok()
        );
        assert!(
            run_pg_restore_to_dbname(&pg_restore, &dump_file, " ", &ok_env)
                .await
                .is_err()
        );

        assert!(stream_pg_dump_to_file(
            &pg_dump,
            &tmp.path().join("fail.dump"),
            &[("PGDATABASE", "fail_db".to_string())]
        )
        .await
        .is_err());
        assert!(stream_pg_dump_to_file(
            &pg_dump,
            &tmp.path().join("empty.dump"),
            &[("PGDATABASE", "empty_db".to_string())]
        )
        .await
        .is_err());
        assert!(stream_pg_dump_to_file(
            Path::new("/nonexistent/pg_dump"),
            &tmp.path().join("x.dump"),
            &ok_env
        )
        .await
        .is_err());

        // Local backend round-trip + missing dir read_dir Err branch.
        assert!(
            LocalBackupStorage::new(tmp.path().join("no-such-local-dir"))
                .list_prefix("x")
                .await?
                .is_empty()
        );
        let local_root = tmp.path().join("local_store");
        let env = EnvSource::from_pairs([(
            crate::pg_governance::BACKUP_STORAGE_DIR_ENV,
            local_root.to_str().unwrap_or_default(),
        )]);
        let backend = build_backup_storage_backend("local", &Map::new(), &Map::new(), &env)?;
        assert_eq!(backend.destination_type(), "local");
        assert_eq!(backend.folder_prefix(), "");
        // list_prefix on non-existent local_root hits read_dir Err branch cleanly.
        assert!(backend.list_prefix("bk1/").await?.is_empty());
        assert!(backend.test_access().await.is_ok());
        backend
            .put_file(
                "bk1/postgres.dump",
                &dump_file,
                size,
                &sha,
                "application/octet-stream",
            )
            .await?;
        backend
            .put_bytes("bk1/manifest.json", b"{}", "application/json")
            .await?;
        let dl = tmp.path().join("local_dl.dump");
        assert!(backend.get_to_file("bk1/postgres.dump", &dl).await.is_ok());
        assert_eq!(backend.list_prefix("bk1/").await?.len(), 2);
        assert!(backend
            .display_location("bk1/manifest.json")
            .contains("manifest.json"));
        assert_eq!(backend.delete_prefix("bk1/").await?, 2);
        assert!(backend.get_bytes("../escape").await.is_err());
        assert!(backend.get_bytes("bk1/missing").await.is_err());
        assert!(build_backup_storage_backend("unknown", &Map::new(), &Map::new(), &env).is_err());

        // Mock HTTP server acting as both S3 and Azure Blob Storage!
        type MockObjectStore = Arc<RwLock<BTreeMap<String, Vec<u8>>>>;
        let objects: MockObjectStore = Arc::new(RwLock::new(BTreeMap::new()));
        let app = Router::new()
            .route(
                "/s3/{bucket}",
                get(
                    |State(store): State<MockObjectStore>,
                     Query(q): Query<BTreeMap<String, String>>| async move {
                        let prefix = q.get("prefix").cloned().unwrap_or_default();
                        let mut xml = String::from("<ListBucketResult>");
                        for k in store.read().keys().filter(|k| k.starts_with(&prefix)) {
                            xml.push_str(&format!("<Contents><Key>{k}</Key></Contents>"));
                        }
                        xml.push_str("</ListBucketResult>");
                        (StatusCode::OK, xml)
                    },
                ),
            )
            .route(
                "/s3/{bucket}/{*key}",
                get(
                    |State(store): State<MockObjectStore>,
                     AxumPath((_b, key)): AxumPath<(String, String)>| async move {
                        match store.read().get(&key).cloned() {
                            Some(b) => (StatusCode::OK, b),
                            None => (StatusCode::NOT_FOUND, Vec::new()),
                        }
                    },
                )
                .put(
                    |State(store): State<MockObjectStore>,
                     AxumPath((_b, key)): AxumPath<(String, String)>,
                     body: Bytes| async move {
                        store.write().insert(key, body.to_vec());
                        StatusCode::OK
                    },
                )
                .delete(
                    |State(store): State<MockObjectStore>,
                     AxumPath((_b, key)): AxumPath<(String, String)>| async move {
                        store.write().remove(&key);
                        StatusCode::NO_CONTENT
                    },
                ),
            )
            .route(
                "/az/{container}",
                get(
                    |State(store): State<MockObjectStore>,
                     Query(q): Query<BTreeMap<String, String>>| async move {
                        let prefix = q.get("prefix").cloned().unwrap_or_default();
                        let mut xml = String::from("<EnumerationResults><Blobs>");
                        for k in store.read().keys().filter(|k| k.starts_with(&prefix)) {
                            xml.push_str(&format!("<Blob><Name>{k}</Name></Blob>"));
                        }
                        xml.push_str("</Blobs></EnumerationResults>");
                        (StatusCode::OK, xml)
                    },
                ),
            )
            .route(
                "/az/{container}/{*key}",
                get(
                    |State(store): State<MockObjectStore>,
                     AxumPath((_c, key)): AxumPath<(String, String)>| async move {
                        match store.read().get(&key).cloned() {
                            Some(b) => (StatusCode::OK, b),
                            None => (StatusCode::NOT_FOUND, Vec::new()),
                        }
                    },
                )
                .put(
                    |State(store): State<MockObjectStore>,
                     AxumPath((_c, key)): AxumPath<(String, String)>,
                     body: Bytes| async move {
                        store.write().insert(key, body.to_vec());
                        StatusCode::CREATED
                    },
                )
                .delete(
                    |State(store): State<MockObjectStore>,
                     AxumPath((_c, key)): AxumPath<(String, String)>| async move {
                        store.write().remove(&key);
                        StatusCode::ACCEPTED
                    },
                ),
            )
            .with_state(objects);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        fn json_map(v: Value) -> Map<String, Value> {
            v.as_object().cloned().unwrap_or_default()
        }
        // S3-compatible + GCS HMAC + S3 config validation + Debug + default endpoints.
        let s3_cfg = json_map(json!({
            "endpoint": format!("http://{addr}/s3"),
            "bucket": "bk",
            "region": "us-east-1",
            "accessKeyId": "AKIA",
            "folder": "backups/"
        }));
        let s3_sec = json_map(json!({"secretAccessKey": "SECRET"}));
        assert!(S3BackupStorage::from_config("s3", &Map::new(), &Map::new()).is_err());
        assert!(
            S3BackupStorage::from_config("s3", &json_map(json!({"bucket": "b"})), &s3_sec).is_err()
        );
        assert!(S3BackupStorage::from_config(
            "s3",
            &json_map(json!({"bucket": "b", "accessKeyId": "a"})),
            &Map::new()
        )
        .is_err());
        assert!(S3BackupStorage::from_config(
            "s3-compatible",
            &json_map(json!({"bucket": "b", "accessKeyId": "a"})),
            &s3_sec
        )
        .is_err());
        let s3_default_cfg =
            json_map(json!({"bucket": "bk", "region": "eu-west-1", "accessKeyId": "a"}));
        let s3_default = S3BackupStorage::from_config("s3", &s3_default_cfg, &s3_sec)?;
        assert!(format!("{s3_default:?}").contains("S3BackupStorage"));
        assert!(!format!("{s3_default:?}").contains("SECRET"));
        let (aws_url, _, _) = s3_default.object_target("run/manifest.json")?;
        assert_eq!(
            aws_url,
            "https://bk.s3.eu-west-1.amazonaws.com/run/manifest.json"
        );
        let s3_portless_cfg = json_map(json!({
            "endpoint": "https://s3.custom.example",
            "bucket": "bk",
            "accessKeyId": "a"
        }));
        let s3_portless = S3BackupStorage::from_config("s3-compatible", &s3_portless_cfg, &s3_sec)?;
        let (_, _, portless_host) = s3_portless.object_target("k")?;
        assert_eq!(portless_host, "s3.custom.example");
        let s3_bad_ep_cfg = json_map(json!({
            "endpoint": "not a valid url",
            "bucket": "bk",
            "accessKeyId": "a"
        }));
        let s3_bad_ep = S3BackupStorage::from_config("s3-compatible", &s3_bad_ep_cfg, &s3_sec)?;
        assert!(s3_bad_ep.object_target("k").is_err());

        for kind in ["s3-compatible", "google-cloud-storage", "s3"] {
            let b = build_backup_storage_backend(kind, &s3_cfg, &s3_sec, &env)?;
            assert_eq!(b.destination_type(), kind);
            assert_eq!(b.folder_prefix(), "backups/");
            assert!(b.test_access().await.is_ok());
            b.put_file(
                "backups/run1/postgres.dump",
                &dump_file,
                size,
                &sha,
                "application/octet-stream",
            )
            .await?;
            b.put_bytes(
                "backups/run1/manifest.json",
                b"{\"schemaVersion\":1}",
                "application/json",
            )
            .await?;
            let dl = tmp.path().join(format!("{kind}.dump"));
            assert_eq!(
                b.get_to_file("backups/run1/postgres.dump", &dl).await?,
                size
            );
            assert_eq!(b.list_prefix("backups/run1/").await?.len(), 2);
            assert_eq!(b.delete_prefix("backups/run1/").await?, 2);
            // Missing key triggers 404 branch on mock S3 server.
            assert!(b.get_bytes("backups/missing.json").await.is_err());
        }

        // Azure SAS + SharedKey round-trip + Debug + default endpoint + validation.
        assert!(AzureBackupStorage::from_config(&Map::new(), &Map::new()).is_err());
        assert!(AzureBackupStorage::from_config(
            &json_map(json!({"accountName": "acct"})),
            &Map::new()
        )
        .is_err());
        let az_sas_cfg = json_map(json!({
            "endpoint": format!("http://{addr}/az"),
            "accountName": "acct",
            "container": "backups",
            "authentication": "sas"
        }));
        let az_sas_sec = json_map(json!({"sasToken": "sv=2022&sig=abc"}));
        assert!(AzureBackupStorage::from_config(&az_sas_cfg, &Map::new()).is_err());
        let az_default_cfg = json_map(json!({
            "accountName": "acct",
            "container": "backups",
            "authentication": "sas"
        }));
        let az_default = AzureBackupStorage::from_config(&az_default_cfg, &az_sas_sec)?;
        assert!(format!("{az_default:?}").contains("AzureBackupStorage"));
        assert!(!format!("{az_default:?}").contains("sig=abc"));
        assert_eq!(az_default.folder_prefix(), BACKUP_DEFAULT_FOLDER);
        let az_key_cfg = json_map(json!({
            "endpoint": format!("http://{addr}/az"),
            "accountName": "acct",
            "container": "backups",
            "authentication": "access-key"
        }));
        let az_key_sec = json_map(json!({
            "accountKey": BASE64_STD.encode(b"0123456789abcdef0123456789abcdef")
        }));
        assert!(AzureBackupStorage::from_config(&az_key_cfg, &Map::new()).is_err());

        for (cfg, sec) in [(az_sas_cfg, az_sas_sec), (az_key_cfg, az_key_sec)] {
            let b = build_backup_storage_backend("azure-blob-storage", &cfg, &sec, &env)?;
            assert_eq!(b.destination_type(), "azure-blob-storage");
            assert!(b.test_access().await.is_ok());
            b.put_file(
                "oneuptime/backups/r1/postgres.dump",
                &dump_file,
                size,
                &sha,
                "application/octet-stream",
            )
            .await?;
            let dl = tmp.path().join("az.dump");
            assert_eq!(
                b.get_to_file("oneuptime/backups/r1/postgres.dump", &dl)
                    .await?,
                size
            );
            assert_eq!(b.delete_prefix("oneuptime/backups/r1/").await?, 1);
            assert!(b.get_bytes("oneuptime/backups/missing.json").await.is_err());
        }

        let _ = shutdown_tx.send(());
        let _ = srv.await;
        Ok(())
    }
}
