//! Hooks for `BackupSetting` (Node's `BackupSettingService`).
//!
//! - Strips `secrets` from `select`, `query`, and returned rows for non-root callers.
//! - Requires `is_root || is_master_admin` for create and update (`NotAuthorized`).
//! - Rejects non-root writes to server bookkeeping columns (`nextBackupAt`, `lastFailureNotifiedAt`,
//!   `retryBackupAt`, `nextDrillAt`).
//! - Enforces singleton constraint (`count > 0` => `BadData` on create).
//! - Validates `destinationType`, `frequency`, `timeOfDay` (`HH:MM`), `dayOfWeek` (`0..=6`), and
//!   `retentionInDays` (`1..=3650`).
//! - Defaults `isEnabled = true` and `includesClickhouse = true`, computes `nextBackupAt`, and
//!   clears `nextDrillAt` whenever schedule, destination, or enablement changes.

use crate::js;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveTime, TimeZone, Utc};
use ou_db_pg::{
    CreateBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnFind,
    OnUpdate, PgRow, UpdateBy,
};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, AddressTier, SsrfPolicy};
use serde_json::{Map, Value};
use std::net::IpAddr;
use url::Url;

const BOOKKEEPING_COLUMNS: &[&str] = &[
    "nextBackupAt",
    "lastFailureNotifiedAt",
    "retryBackupAt",
    "nextDrillAt",
];

const VALID_FREQUENCIES: &[&str] = &[
    "every-hour",
    "every-6-hours",
    "every-12-hours",
    "daily",
    "weekly",
];

const VALID_DESTINATION_TYPES: &[&str] = &[
    "s3",
    "s3-compatible",
    "google-cloud-storage",
    "azure-blob-storage",
];

const SCHEDULE_OR_DEST_COLUMNS: &[&str] = &[
    "isEnabled",
    "isDrillEnabled",
    "frequency",
    "timeOfDay",
    "dayOfWeek",
    "destinationType",
    "destinationProvider",
    "config",
    "secrets",
];

const MIN_RETENTION_DAYS: i64 = 1;
const MAX_RETENTION_DAYS: i64 = 3650;
const MAX_FOLDER_LENGTH: usize = 512;
const MAX_SECRET_LENGTH: usize = 4096;

const DESTINATION_TOUCH_COLUMNS: &[&str] = &[
    "destinationType",
    "destinationProvider",
    "config",
    "secrets",
];

fn has_control_or_space(value: &str) -> bool {
    value.bytes().any(|b| b <= 32 || b == 127)
}

fn has_control_char(value: &str) -> bool {
    value.bytes().any(|b| b < 32 || b == 127)
}

fn parse_json_object(value: Option<&Value>, label: &str) -> Result<Map<String, Value>, DbError> {
    let Some(val) = value else {
        return Ok(Map::new());
    };
    match val {
        Value::Null => Ok(Map::new()),
        Value::Object(map) => Ok(map.clone()),
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(Map::new());
            }
            let parsed: Value = serde_json::from_str(trimmed)
                .map_err(|_| DbError::BadData(format!("{label} must be valid JSON.")))?;
            match parsed {
                Value::Object(map) => Ok(map),
                Value::Null => Ok(Map::new()),
                _ => Err(DbError::BadData(format!("{label} must be a JSON object."))),
            }
        }
        _ => Err(DbError::BadData(format!("{label} must be a JSON object."))),
    }
}

fn store_secrets(secrets: &Map<String, Value>) -> Value {
    if secrets.is_empty() {
        Value::Null
    } else {
        Value::String(Value::Object(secrets.clone()).to_string())
    }
}

fn resolve_provider(dest_type: &str, provider: Option<&Value>) -> Result<String, DbError> {
    let default_provider = match dest_type {
        "s3" => "amazon-s3",
        "s3-compatible" => "other-s3-compatible",
        "google-cloud-storage" => "google-cloud-storage",
        "azure-blob-storage" => "azure-blob-storage",
        _ => {
            return Err(DbError::BadData(
                "Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage or Azure Blob Storage.".to_string(),
            ));
        }
    };
    let Some(raw) = provider
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(default_provider.to_string());
    };
    let expected_type = match raw {
        "amazon-s3" => Some("s3"),
        "cloudflare-r2" | "backblaze-b2" | "wasabi" | "minio" | "other-s3-compatible" => {
            Some("s3-compatible")
        }
        "google-cloud-storage" => Some("google-cloud-storage"),
        "azure-blob-storage" => Some("azure-blob-storage"),
        _ => None,
    };
    if let Some(provider_type) = expected_type {
        if provider_type != dest_type {
            return Err(DbError::BadData(format!(
                "Provider '{raw}' does not match destinationType '{dest_type}'. Choose the destination again."
            )));
        }
        return Ok(raw.to_string());
    }
    Ok(default_provider.to_string())
}

fn is_amazon_s3_bucket_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(3..=63).contains(&bytes.len()) {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    if value.contains("..") {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'.' || b == b'-')
}

fn is_s3_compatible_bucket_name(value: &str) -> bool {
    (1..=255).contains(&value.len())
        && !value.contains('/')
        && !value.contains('\\')
        && !has_control_or_space(value)
}

fn is_gcs_bucket_name(value: &str) -> bool {
    let max_len = if value.contains('.') { 222 } else { 63 };
    let bytes = value.as_bytes();
    if !(3..=max_len).contains(&bytes.len()) {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| is_alnum(b) || b == b'-' || b == b'_' || b == b'.')
}

fn is_s3_region_name(value: &str) -> bool {
    (1..=50).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_azure_storage_account_name(value: &str) -> bool {
    (3..=24).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_azure_container_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(3..=63).contains(&bytes.len()) {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    if value.contains("--") {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'-')
}

fn is_sas_token(value: &str) -> bool {
    let token = value.strip_prefix('?').unwrap_or(value);
    if has_control_or_space(token) {
        return false;
    }
    token
        .split('&')
        .any(|part| part.strip_prefix("sig=").is_some_and(|sig| !sig.is_empty()))
}

fn is_azure_base64_key(value: &str) -> bool {
    if value.len() < 16 || !value.len().is_multiple_of(4) {
        return false;
    }
    let len = value.len();
    for (idx, b) in value.bytes().enumerate() {
        let is_pad = b == b'=' && idx + 2 >= len;
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || is_pad) {
            return false;
        }
    }
    true
}

fn validate_folder(folder: &str) -> Result<(), DbError> {
    if folder.len() > MAX_FOLDER_LENGTH {
        return Err(DbError::BadData(format!(
            "Folder can be at most {MAX_FOLDER_LENGTH} characters long."
        )));
    }
    if has_control_char(folder) || folder.contains('\\') {
        return Err(DbError::BadData(
            "Folder cannot hold a backslash or a control character.".to_string(),
        ));
    }
    if folder.split('/').any(|part| part == "." || part == "..") {
        return Err(DbError::BadData(
            "Folder cannot hold a \".\" or \"..\" part.".to_string(),
        ));
    }
    Ok(())
}

/// Validates an S3-compatible endpoint URL and enforces backup egress SSRF policy:
/// allows private LAN addresses (e.g. MinIO beside OneUptime), but refuses loopback,
/// link-local, metadata, unspecified, multicast, broadcast, and reserved addresses.
async fn validate_s3_compatible_endpoint(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DbError::BadData("Endpoint is required.".to_string()));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        DbError::BadData(
            "Endpoint must be a valid HTTP or HTTPS URL, such as https://minio.example.com:9000."
                .to_string(),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(DbError::BadData(
            "Endpoint must use http:// or https://.".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DbError::BadData(
            "Endpoint cannot contain embedded credentials.".to_string(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(DbError::BadData(
            "Endpoint must be the storage's address without a query or a fragment, such as https://minio.example.com:9000."
                .to_string(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| DbError::BadData("Endpoint must include a hostname.".to_string()))?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');

    let policy = SsrfPolicy {
        allow_private_networks: true,
        ..SsrfPolicy::default()
    };
    policy.validate_url(trimmed).map_err(|err| {
        DbError::BadData(format!(
            "Backup destination endpoint address is not allowed: {err}"
        ))
    })?;

    if is_forbidden_hostname(bare_host) {
        return Err(DbError::BadData(
            "Backup destination endpoint cannot target loopback, link-local, or metadata addresses."
                .to_string(),
        ));
    }
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if matches!(classify_ip(ip), AddressTier::Forbidden) {
            return Err(DbError::BadData(
                "Backup destination endpoint cannot target loopback, link-local, or metadata addresses."
                    .to_string(),
            ));
        }
    } else if let Some(port) = parsed.port_or_known_default() {
        if let Ok(resolved) = tokio::net::lookup_host((bare_host, port)).await {
            let ips: Vec<IpAddr> = resolved.map(|addr| addr.ip()).collect();
            if !ips.is_empty() {
                policy
                    .validate_host_and_ips(bare_host, &ips)
                    .map_err(|err| {
                        DbError::BadData(format!(
                            "Backup destination endpoint address is not allowed: {err}"
                        ))
                    })?;
            }
        }
    }

    Ok(trimmed.to_string())
}

fn read_text(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn known_secret_keys(dest_type: &str) -> &'static [&'static str] {
    match dest_type {
        "s3" | "s3-compatible" | "google-cloud-storage" => &["secretAccessKey"],
        "azure-blob-storage" => &["sasToken", "accountKey"],
        _ => &[],
    }
}

/// Merges incoming backup secrets over stored secrets (`BackupSettingService.mergeSecrets`).
/// Changing `destinationType` discards all stored secrets from the previous destination.
fn merge_backup_secrets(
    dest_type: &str,
    stored_type: &str,
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, DbError> {
    let mut merged = if stored_type == dest_type {
        stored.clone()
    } else {
        Map::new()
    };
    let allowed = known_secret_keys(dest_type);
    for (k, v) in provided {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        match v {
            Value::Null => {
                if !allowed.contains(&k.as_str()) && !merged.contains_key(k) {
                    return Err(DbError::BadData(format!(
                        "Credentials contains an unknown setting \"{k}\" for {dest_type}."
                    )));
                }
                merged.remove(k);
            }
            Value::String(s) if s.trim().is_empty() => {}
            other => {
                merged.insert(k.clone(), other.clone());
            }
        }
    }
    Ok(merged)
}

struct ValidatedDestination {
    dest_type: String,
    provider: String,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
}

async fn validate_destination(
    dest_type: &str,
    provider: Option<&Value>,
    raw_config: &Map<String, Value>,
    raw_secrets: &Map<String, Value>,
) -> Result<ValidatedDestination, DbError> {
    let resolved_provider = resolve_provider(dest_type, provider)?;

    // Normalize config and secrets to trimmed strings for applicable fields.
    let mut config = Map::new();
    let mut secrets = Map::new();
    let keep_str = |src: &Map<String, Value>, dst: &mut Map<String, Value>, key: &str| {
        if let Some(val) = src.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                dst.insert(key.to_string(), Value::String(trimmed.to_string()));
            }
        }
    };

    for secret_val in raw_secrets.values() {
        if let Some(s) = secret_val.as_str() {
            if s.trim().len() > MAX_SECRET_LENGTH {
                return Err(DbError::BadData(
                    "A credential is longer than any key a storage gives out. Paste it again."
                        .to_string(),
                ));
            }
        }
    }

    keep_str(raw_config, &mut config, "folder");
    let folder = read_text(&config, "folder");
    if !folder.is_empty() {
        validate_folder(&folder)?;
    }

    match dest_type {
        "s3" => {
            keep_str(raw_config, &mut config, "bucket");
            keep_str(raw_config, &mut config, "region");
            keep_str(raw_config, &mut config, "accessKeyId");
            if !config.contains_key("region") {
                config.insert("region".to_string(), Value::String("us-east-1".to_string()));
            }
            keep_str(raw_secrets, &mut secrets, "secretAccessKey");

            let bucket = read_text(&config, "bucket");
            if bucket.is_empty() {
                return Err(DbError::BadData(
                    "Configuration requires Bucket.".to_string(),
                ));
            }
            if !is_amazon_s3_bucket_name(&bucket) {
                return Err(DbError::BadData(
                    "Bucket must be an S3 bucket name: 3 to 63 lowercase letters, digits, dots and hyphens, starting and ending with a letter or digit."
                        .to_string(),
                ));
            }
            let region = read_text(&config, "region");
            if !is_s3_region_name(&region) {
                return Err(DbError::BadData(
                    "Region must be a region name such as us-east-1: letters, digits and hyphens."
                        .to_string(),
                ));
            }
            let access_key = read_text(&config, "accessKeyId");
            if access_key.is_empty() {
                return Err(DbError::BadData(
                    "Configuration requires Access key ID.".to_string(),
                ));
            }
            if access_key.len() > 128 || has_control_or_space(&access_key) {
                return Err(DbError::BadData(
                    "Access key ID must be the key's ID, without spaces.".to_string(),
                ));
            }
            let secret = read_text(&secrets, "secretAccessKey");
            if secret.is_empty() {
                return Err(DbError::BadData(
                    "Credentials requires Secret access key.".to_string(),
                ));
            }
            if has_control_or_space(&secret) {
                return Err(DbError::BadData(
                    "Secret access key cannot hold spaces or line breaks.".to_string(),
                ));
            }
        }
        "s3-compatible" => {
            keep_str(raw_config, &mut config, "endpoint");
            keep_str(raw_config, &mut config, "bucket");
            keep_str(raw_config, &mut config, "accessKeyId");
            keep_str(raw_config, &mut config, "region");
            keep_str(raw_secrets, &mut secrets, "secretAccessKey");

            let endpoint_raw = read_text(&config, "endpoint");
            let endpoint = validate_s3_compatible_endpoint(&endpoint_raw).await?;
            config.insert("endpoint".to_string(), Value::String(endpoint));

            let bucket = read_text(&config, "bucket");
            if bucket.is_empty() {
                return Err(DbError::BadData(
                    "Configuration requires Bucket.".to_string(),
                ));
            }
            if !is_s3_compatible_bucket_name(&bucket) {
                return Err(DbError::BadData(
                    "Bucket must be a bucket name, without slashes or spaces.".to_string(),
                ));
            }
            let region = read_text(&config, "region");
            if !region.is_empty() && !is_s3_region_name(&region) {
                return Err(DbError::BadData(
                    "Region must be a region name such as us-east-1, or empty.".to_string(),
                ));
            }
            let access_key = read_text(&config, "accessKeyId");
            if access_key.is_empty() {
                return Err(DbError::BadData(
                    "Configuration requires Access key ID.".to_string(),
                ));
            }
            if access_key.len() > 128 || has_control_or_space(&access_key) {
                return Err(DbError::BadData(
                    "Access key ID must be the key's ID, without spaces.".to_string(),
                ));
            }
            let secret = read_text(&secrets, "secretAccessKey");
            if secret.is_empty() {
                return Err(DbError::BadData(
                    "Credentials requires Secret access key.".to_string(),
                ));
            }
            if has_control_or_space(&secret) {
                return Err(DbError::BadData(
                    "Secret access key cannot hold spaces or line breaks.".to_string(),
                ));
            }
        }
        "google-cloud-storage" => {
            keep_str(raw_config, &mut config, "bucket");
            keep_str(raw_config, &mut config, "accessKeyId");
            keep_str(raw_secrets, &mut secrets, "secretAccessKey");

            let bucket = read_text(&config, "bucket");
            if bucket.is_empty() {
                return Err(DbError::BadData(
                    "Configuration requires Bucket.".to_string(),
                ));
            }
            if !is_gcs_bucket_name(&bucket) {
                return Err(DbError::BadData(
                    "Bucket must be a Cloud Storage bucket name: 3 to 63 lowercase letters, digits, hyphens, underscores and dots, starting and ending with a letter or digit."
                        .to_string(),
                ));
            }
            let access_key = read_text(&config, "accessKeyId");
            if access_key.is_empty() {
                return Err(DbError::BadData(
                    "Configuration requires HMAC access key.".to_string(),
                ));
            }
            if access_key.len() > 128 || has_control_or_space(&access_key) {
                return Err(DbError::BadData(
                    "Access key ID must be the key's ID, without spaces.".to_string(),
                ));
            }
            let secret = read_text(&secrets, "secretAccessKey");
            if secret.is_empty() {
                return Err(DbError::BadData(
                    "Credentials requires HMAC secret.".to_string(),
                ));
            }
            if has_control_or_space(&secret) {
                return Err(DbError::BadData(
                    "Secret access key cannot hold spaces or line breaks.".to_string(),
                ));
            }
        }
        "azure-blob-storage" => {
            keep_str(raw_config, &mut config, "accountName");
            keep_str(raw_config, &mut config, "container");
            keep_str(raw_config, &mut config, "authentication");
            keep_str(raw_config, &mut config, "cloud");
            let auth_raw = if config.contains_key("authentication") {
                read_text(&config, "authentication")
            } else {
                "sas".to_string()
            };
            let auth = match auth_raw.as_str() {
                "sas" | "sas-token" => {
                    config.insert("authentication".to_string(), Value::String("sas".to_string()));
                    "sas"
                }
                "access-key" => {
                    config.insert(
                        "authentication".to_string(),
                        Value::String("access-key".to_string()),
                    );
                    "access-key"
                }
                _ => {
                    return Err(DbError::BadData(
                        "Configuration authentication must be 'sas' or 'access-key'.".to_string(),
                    ));
                }
            };
            if let Some(cloud) = config.get("cloud").and_then(Value::as_str) {
                if !matches!(cloud, "public" | "usgov" | "china") {
                    return Err(DbError::BadData(
                        "Configuration cloud must be 'public', 'usgov', or 'china'.".to_string(),
                    ));
                }
            }
            let account = read_text(&config, "accountName");
            if account.is_empty() || !is_azure_storage_account_name(&account) {
                return Err(DbError::BadData(
                    "Storage account must be the account's name: 3 to 24 lowercase letters and digits."
                        .to_string(),
                ));
            }
            let container = read_text(&config, "container");
            if container.is_empty() || !is_azure_container_name(&container) {
                return Err(DbError::BadData(
                    "Container must be a container name: 3 to 63 lowercase letters, digits and hyphens, starting and ending with a letter or digit."
                        .to_string(),
                ));
            }
            if auth == "sas" {
                keep_str(raw_secrets, &mut secrets, "sasToken");
                let token = read_text(&secrets, "sasToken");
                if token.is_empty() {
                    return Err(DbError::BadData(
                        "Credentials requires SAS token.".to_string(),
                    ));
                }
                if !is_sas_token(&token) {
                    return Err(DbError::BadData(
                        "SAS token must be a shared access signature, such as sv=...&sp=racwdl&...&sig=... - copy it from the storage account's Shared access signature page."
                            .to_string(),
                    ));
                }
            } else {
                keep_str(raw_secrets, &mut secrets, "accountKey");
                let key = read_text(&secrets, "accountKey");
                if key.is_empty() {
                    return Err(DbError::BadData(
                        "Credentials requires Access key.".to_string(),
                    ));
                }
                if !is_azure_base64_key(&key) {
                    return Err(DbError::BadData(
                        "Access key must be one of the storage account's access keys, as the portal shows it."
                            .to_string(),
                    ));
                }
            }
        }
        _ => {
            return Err(DbError::BadData(
                "Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage or Azure Blob Storage.".to_string(),
            ));
        }
    }

    Ok(ValidatedDestination {
        dest_type: dest_type.to_string(),
        provider: resolved_provider,
        config,
        secrets,
    })
}

/// Model hooks for `BackupSetting`.
#[derive(Debug, Default, Clone, Copy)]
pub struct BackupSettingHooks;

fn require_admin_or_root(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(
            "Only master administrators can manage backup settings.".to_string(),
        ))
    }
}

fn reject_bookkeeping_writes(data: &PgRow, props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    for col in BOOKKEEPING_COLUMNS {
        if data.contains_key(*col) {
            return Err(DbError::BadData(format!(
                "BackupSetting column '{col}' is managed by the server and cannot be set directly."
            )));
        }
    }
    Ok(())
}

fn validate_destination_type(val: &Value) -> Result<String, DbError> {
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "destinationType must be a valid backup destination type.".to_string(),
        ));
    };
    let trimmed = js::trim(s);
    if !VALID_DESTINATION_TYPES.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "Invalid backup destinationType '{trimmed}'. Valid types are: {}.",
            VALID_DESTINATION_TYPES.join(", ")
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_frequency(val: &Value) -> Result<String, DbError> {
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "frequency must be a valid backup schedule frequency.".to_string(),
        ));
    };
    let trimmed = js::trim(s);
    if !VALID_FREQUENCIES.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "Invalid backup frequency '{trimmed}'. Valid values are: {}.",
            VALID_FREQUENCIES.join(", ")
        )));
    }
    Ok(trimmed.to_string())
}

/// Parses `"HH:MM"` with `00 <= HH <= 23` and `00 <= MM <= 59`.
fn parse_time_of_day(raw: &str) -> Result<(u32, u32), DbError> {
    let trimmed = js::trim(raw);
    let bytes = trimmed.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return Err(DbError::BadData(
            "timeOfDay must be formatted as HH:MM in 24-hour time (00:00 to 23:59).".to_string(),
        ));
    }
    let hour: u32 = trimmed[0..2].parse().map_err(|_| {
        DbError::BadData(
            "timeOfDay must be formatted as HH:MM in 24-hour time (00:00 to 23:59).".to_string(),
        )
    })?;
    let minute: u32 = trimmed[3..5].parse().map_err(|_| {
        DbError::BadData(
            "timeOfDay must be formatted as HH:MM in 24-hour time (00:00 to 23:59).".to_string(),
        )
    })?;
    if hour > 23 || minute > 59 {
        return Err(DbError::BadData(
            "timeOfDay must be between 00:00 and 23:59.".to_string(),
        ));
    }
    Ok((hour, minute))
}

fn validate_time_of_day(val: &Value) -> Result<String, DbError> {
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "timeOfDay must be a string in HH:MM format.".to_string(),
        ));
    };
    let (h, m) = parse_time_of_day(s)?;
    Ok(format!("{h:02}:{m:02}"))
}

fn parse_whole_i64(field: &str, val: &Value) -> Result<i64, DbError> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64
                {
                    Ok(f as i64)
                } else {
                    Err(DbError::BadData(format!("{field} must be a whole number.")))
                }
            } else {
                Err(DbError::BadData(format!("{field} must be a whole number.")))
            }
        }
        _ => Err(DbError::BadData(format!("{field} must be a whole number."))),
    }
}

fn validate_day_of_week(val: &Value) -> Result<i64, DbError> {
    let day = parse_whole_i64("dayOfWeek", val)?;
    if !(0..=6).contains(&day) {
        return Err(DbError::BadData(
            "dayOfWeek must be an integer between 0 (Sunday) and 6 (Saturday).".to_string(),
        ));
    }
    Ok(day)
}

fn validate_retention_days(val: &Value) -> Result<i64, DbError> {
    let days = parse_whole_i64("retentionInDays", val)?;
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&days) {
        return Err(DbError::BadData(format!(
            "retentionInDays must be between {MIN_RETENTION_DAYS} and {MAX_RETENTION_DAYS}."
        )));
    }
    Ok(days)
}

/// Computes the next UTC backup timestamp strictly after `now` for the given schedule.
pub fn compute_next_backup_at(
    now: DateTime<Utc>,
    frequency: &str,
    time_of_day: &str,
    day_of_week: i64,
) -> DateTime<Utc> {
    let (hour, minute) = parse_time_of_day(time_of_day).unwrap_or((2, 0));

    match frequency {
        "every-hour" => next_interval_hour(now, 1, hour, minute),
        "every-6-hours" => next_interval_hour(now, 6, hour, minute),
        "every-12-hours" => next_interval_hour(now, 12, hour, minute),
        "weekly" => {
            let target_wd = day_of_week.clamp(0, 6) as u32; // 0 = Sun .. 6 = Sat
            let current_wd = now.weekday().num_days_from_sunday();
            let days_ahead = (target_wd + 7 - current_wd) % 7;
            let time = NaiveTime::from_hms_opt(hour, minute, 0).unwrap_or(NaiveTime::MIN);
            let date = now.date_naive() + ChronoDuration::days(i64::from(days_ahead));
            let candidate = Utc.from_utc_datetime(&date.and_time(time));
            if candidate > now {
                candidate
            } else {
                candidate + ChronoDuration::days(7)
            }
        }
        _ => {
            // "daily"
            let time = NaiveTime::from_hms_opt(hour, minute, 0).unwrap_or(NaiveTime::MIN);
            let candidate = Utc.from_utc_datetime(&now.date_naive().and_time(time));
            if candidate > now {
                candidate
            } else {
                candidate + ChronoDuration::days(1)
            }
        }
    }
}

fn next_interval_hour(
    now: DateTime<Utc>,
    step_hours: i64,
    hour: u32,
    minute: u32,
) -> DateTime<Utc> {
    let day_start = Utc
        .with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .unwrap_or(now);
    let anchor = day_start
        + ChronoDuration::hours(i64::from(hour))
        + ChronoDuration::minutes(i64::from(minute));
    let interval_secs = step_hours * 3600;
    let diff_secs = (now - anchor).num_seconds();
    let steps = diff_secs.div_euclid(interval_secs) + 1;
    anchor + ChronoDuration::seconds(steps * interval_secs)
}

#[async_trait]
impl ModelHooks for BackupSettingHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                select.remove("secrets");
            }
            find_by.query.remove("secrets");
        }
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if !on_find.find_by.props.is_root {
            for row in &mut rows {
                row.remove("secrets");
            }
        }
        Ok(rows)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        require_admin_or_root(&create_by.props)?;
        reject_bookkeeping_writes(&create_by.data, &create_by.props)?;

        let existing = ctx
            .service
            .count_by(
                ctx.table,
                Map::new(),
                None,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .count;
        if existing > 0 {
            return Err(DbError::BadData(
                "Backup settings already exist. Update the existing configuration instead."
                    .to_string(),
            ));
        }

        let Some(dest_val) = create_by.data.get("destinationType").cloned() else {
            return Err(DbError::BadData(
                "destinationType is required when creating backup settings.".to_string(),
            ));
        };
        let dest = validate_destination_type(&dest_val)?;
        let raw_cfg = parse_json_object(create_by.data.get("config"), "Configuration")?;
        let raw_sec = parse_json_object(create_by.data.get("secrets"), "Credentials")?;
        let validated = validate_destination(
            &dest,
            create_by.data.get("destinationProvider"),
            &raw_cfg,
            &raw_sec,
        )
        .await?;
        create_by.data.insert(
            "destinationType".to_string(),
            Value::String(validated.dest_type),
        );
        create_by.data.insert(
            "destinationProvider".to_string(),
            Value::String(validated.provider),
        );
        create_by
            .data
            .insert("config".to_string(), Value::Object(validated.config));
        create_by
            .data
            .insert("secrets".to_string(), store_secrets(&validated.secrets));

        let frequency = match create_by.data.get("frequency").cloned() {
            Some(v) if !v.is_null() => validate_frequency(&v)?,
            _ => "daily".to_string(),
        };
        create_by
            .data
            .insert("frequency".to_string(), Value::String(frequency));

        let time_of_day = match create_by.data.get("timeOfDay").cloned() {
            Some(v) if !v.is_null() => validate_time_of_day(&v)?,
            _ => "02:00".to_string(),
        };
        create_by
            .data
            .insert("timeOfDay".to_string(), Value::String(time_of_day));

        let day_of_week = match create_by.data.get("dayOfWeek").cloned() {
            Some(v) if !v.is_null() => validate_day_of_week(&v)?,
            _ => 0,
        };
        create_by
            .data
            .insert("dayOfWeek".to_string(), Value::from(day_of_week));

        let retention = match create_by.data.get("retentionInDays").cloned() {
            Some(v) if !v.is_null() => validate_retention_days(&v)?,
            _ => 30,
        };
        create_by
            .data
            .insert("retentionInDays".to_string(), Value::from(retention));

        if !create_by.data.contains_key("isEnabled")
            || create_by.data.get("isEnabled").is_some_and(Value::is_null)
        {
            create_by
                .data
                .insert("isEnabled".to_string(), Value::Bool(true));
        }

        if !create_by.data.contains_key("includesClickhouse")
            || create_by
                .data
                .get("includesClickhouse")
                .is_some_and(Value::is_null)
        {
            create_by
                .data
                .insert("includesClickhouse".to_string(), Value::Bool(true));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        if data.contains_key("nextBackupAt") && on_create.create_by.props.is_root {
            return Ok(());
        }
        let is_enabled = data
            .get("isEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if is_enabled {
            let frequency = data
                .get("frequency")
                .and_then(Value::as_str)
                .unwrap_or("daily");
            let time_of_day = data
                .get("timeOfDay")
                .and_then(Value::as_str)
                .unwrap_or("02:00");
            let day_of_week = data.get("dayOfWeek").and_then(Value::as_i64).unwrap_or(0);
            let next = compute_next_backup_at(Utc::now(), frequency, time_of_day, day_of_week);
            data.insert("nextBackupAt".to_string(), Value::String(next.to_rfc3339()));
        } else {
            data.insert("nextBackupAt".to_string(), Value::Null);
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        require_admin_or_root(&update_by.props)?;
        reject_bookkeeping_writes(&update_by.data, &update_by.props)?;

        let touches_destination = DESTINATION_TOUCH_COLUMNS
            .iter()
            .any(|col| update_by.data.contains_key(*col));

        if let Some(val) = update_by.data.get("destinationType").cloned() {
            let dest = validate_destination_type(&val)?;
            update_by
                .data
                .insert("destinationType".to_string(), Value::String(dest));
        }
        if let Some(val) = update_by.data.get("frequency").cloned() {
            let freq = validate_frequency(&val)?;
            update_by
                .data
                .insert("frequency".to_string(), Value::String(freq));
        }
        if let Some(val) = update_by.data.get("timeOfDay").cloned() {
            let tod = validate_time_of_day(&val)?;
            update_by
                .data
                .insert("timeOfDay".to_string(), Value::String(tod));
        }
        if let Some(val) = update_by.data.get("dayOfWeek").cloned() {
            let dow = validate_day_of_week(&val)?;
            update_by
                .data
                .insert("dayOfWeek".to_string(), Value::from(dow));
        }
        if let Some(val) = update_by.data.get("retentionInDays").cloned() {
            let days = validate_retention_days(&val)?;
            update_by
                .data
                .insert("retentionInDays".to_string(), Value::from(days));
        }

        if touches_destination {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("destinationType".to_string(), Value::Bool(true)),
                ("destinationProvider".to_string(), Value::Bool(true)),
                ("config".to_string(), Value::Bool(true)),
                ("secrets".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let Some(current) = rows.first() else {
                return Err(DbError::BadData(
                    "The backup settings no longer exist.".to_string(),
                ));
            };
            let stored_type = current
                .get("destinationType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let target_type = update_by
                .data
                .get("destinationType")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| stored_type.clone());
            let same_type = target_type == stored_type;

            let effective_provider = if update_by.data.contains_key("destinationProvider") {
                update_by.data.get("destinationProvider").cloned()
            } else if same_type {
                current.get("destinationProvider").cloned()
            } else {
                None
            };
            let effective_config = if update_by.data.contains_key("config") {
                parse_json_object(update_by.data.get("config"), "Configuration")?
            } else if same_type {
                parse_json_object(current.get("config"), "Configuration")?
            } else {
                Map::new()
            };
            let stored_secrets = parse_json_object(current.get("secrets"), "Credentials")?;
            let provided_secrets = parse_json_object(update_by.data.get("secrets"), "Credentials")?;
            let merged_secrets = merge_backup_secrets(
                &target_type,
                &stored_type,
                &stored_secrets,
                &provided_secrets,
            )?;

            let validated = validate_destination(
                &target_type,
                effective_provider.as_ref(),
                &effective_config,
                &merged_secrets,
            )
            .await?;

            update_by.data.insert(
                "destinationType".to_string(),
                Value::String(validated.dest_type),
            );
            update_by.data.insert(
                "destinationProvider".to_string(),
                Value::String(validated.provider),
            );
            update_by
                .data
                .insert("config".to_string(), Value::Object(validated.config));
            update_by
                .data
                .insert("secrets".to_string(), store_secrets(&validated.secrets));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let touches_schedule_or_dest = SCHEDULE_OR_DEST_COLUMNS
            .iter()
            .any(|col| update_by.data.contains_key(*col));
        if !touches_schedule_or_dest {
            return Ok(());
        }

        let select = Map::from_iter([
            ("isEnabled".to_string(), Value::Bool(true)),
            ("frequency".to_string(), Value::Bool(true)),
            ("timeOfDay".to_string(), Value::Bool(true)),
            ("dayOfWeek".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        let existing = found.rows.first();

        let is_enabled = update_by
            .data
            .get("isEnabled")
            .and_then(Value::as_bool)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("isEnabled"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(true);
        let frequency = update_by
            .data
            .get("frequency")
            .and_then(Value::as_str)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("frequency"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("daily")
            .to_string();
        let time_of_day = update_by
            .data
            .get("timeOfDay")
            .and_then(Value::as_str)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("timeOfDay"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("02:00")
            .to_string();
        let day_of_week = update_by
            .data
            .get("dayOfWeek")
            .and_then(Value::as_i64)
            .or_else(|| {
                existing
                    .and_then(|r| r.get("dayOfWeek"))
                    .and_then(Value::as_i64)
            })
            .unwrap_or(0);

        if !(update_by.props.is_root && update_by.data.contains_key("nextBackupAt")) {
            if is_enabled {
                let next =
                    compute_next_backup_at(Utc::now(), &frequency, &time_of_day, day_of_week);
                update_by
                    .data
                    .insert("nextBackupAt".to_string(), Value::String(next.to_rfc3339()));
            } else {
                update_by
                    .data
                    .insert("nextBackupAt".to_string(), Value::Null);
            }
        }

        if !(update_by.props.is_root && update_by.data.contains_key("nextDrillAt")) {
            update_by
                .data
                .insert("nextDrillAt".to_string(), Value::Null);
        }

        Ok(())
    }
}
