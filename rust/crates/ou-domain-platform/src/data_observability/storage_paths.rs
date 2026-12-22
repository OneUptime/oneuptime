//! Cloud bucket watched paths collected as tables for Data Observability (Node's
//! `StoragePaths.ts`, `StoragePathCollector.ts`, and `listObjects` in `AwsDataSecurityReader.ts`,
//! `GcpDataSecurityReader.ts`, and `AzureDataSecurityReader.ts`, at `9d77202ce4e`).
//!
//! Each watched path of an AWS S3 bucket, Google Cloud Storage bucket, or Azure Storage Account
//! is listed page by page (names, sizes, and modification times — never object contents) up to
//! [`MAX_OBJECTS_LISTED_PER_PATH`] objects, producing a [`CollectedTable`] of kind
//! `"Storage Path"`.

use crate::data_observability::asset_facts::asset_kind;
use crate::data_observability::engines::http::{
    aws_error_code_of, classify_aws_answer, read_body_text, redact_answer, AwsCredentials,
    DataSourceHttpRetry, HttpRetryVerdict,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::table_health::{CollectedTable, TableHealthSnapshot};
use crate::data_security::cloud::is_aws_region;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use http::Method;
use ou_config::EnvSource;
use ou_domain_core::cloud_savings::aws::{
    external_id_for_project, is_role_arn, role_session_name, role_without_external_id_message,
};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::xml::{decoded as xml_decoded, read_tag, read_tags};
use ou_http_kit::aws_sigv4::{sign_aws_request, AwsSignInput};
use ou_security_connectors::google::ServiceAccount;
use ou_security_connectors::transport::{ConnectorTransport, HttpBody, HttpRequest, HttpResponse};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// Object store kinds whose watched paths can be collected as tables (`OBJECT_STORE_KINDS`).
pub const OBJECT_STORE_KINDS: [&str; 3] = [
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

/// Most watched paths kept per bucket store (`MAX_WATCHED_PATHS_PER_STORE`).
pub const MAX_WATCHED_PATHS_PER_STORE: usize = 50;
const MAX_WATCHED_PATH_LENGTH: usize = 500;
/// Most objects listed for one watched path (`MAX_OBJECTS_LISTED_PER_PATH`).
pub const MAX_OBJECTS_LISTED_PER_PATH: usize = 10_000;
const OBJECTS_PER_PAGE: usize = 1_000;
const AZURE_STORAGE_SERVICE_VERSION: &str = "2023-11-03";
const AZURE_STORAGE_SCOPE: &str = "https://storage.azure.com/.default";
const GCS_READ_SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_only";
const S3_UNREADABLE_STORAGE_CLASSES: [&str; 2] = ["GLACIER", "DEEP_ARCHIVE"];
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Whether `kind` is one of the cloud object store kinds (`isObjectStoreKind`).
pub fn is_object_store_kind(kind: Option<&str>) -> bool {
    kind.is_some_and(|k| OBJECT_STORE_KINDS.contains(&k))
}

/// Cleans and deduplicates newline-separated watched paths (`readWatchedPaths`).
pub fn read_watched_paths(value: Option<&str>) -> Vec<String> {
    let Some(text) = value else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for line in text.split('\n') {
        let trimmed = line.trim().trim_start_matches('/');
        let path = clamp_utf16(trimmed, MAX_WATCHED_PATH_LENGTH).into_owned();
        if !path.is_empty() && seen.insert(path.clone()) {
            paths.push(path);
            if paths.len() >= MAX_WATCHED_PATHS_PER_STORE {
                break;
            }
        }
    }
    paths
}

/// Normalizes watched paths for storage (`normalizeWatchedPaths`).
pub fn normalize_watched_paths(value: Option<&str>) -> Option<String> {
    let paths = read_watched_paths(value);
    (!paths.is_empty()).then(|| paths.join("\n"))
}

/// Target container/bucket and prefix for one watched path (`readStoragePathTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePathTarget {
    pub container: String,
    pub prefix: String,
}

pub fn read_storage_path_target(
    kind: Option<&str>,
    store_name: &str,
    path: &str,
) -> Option<StoragePathTarget> {
    if kind != Some("Azure Storage Account") {
        return Some(StoragePathTarget {
            container: store_name.to_string(),
            prefix: path.to_string(),
        });
    }
    let (container, prefix) = match path.find('/') {
        Some(idx) => (&path[..idx], &path[idx + 1..]),
        None => (path, ""),
    };
    (!container.is_empty()).then(|| StoragePathTarget {
        container: container.to_string(),
        prefix: prefix.to_string(),
    })
}

/// One listed object's metadata (`ObjectStoreObject`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectStoreObject {
    pub key: String,
    pub size_in_bytes: u64,
    pub last_modified: Option<DateTime<Utc>>,
    pub etag: Option<String>,
}

/// One page of listed objects (`ObjectStoreListPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectStoreListPage {
    pub objects: Vec<ObjectStoreObject>,
    pub next_token: Option<String>,
}

/// Listing parameters passed to [`ObjectStoreReader::list_objects`].
#[derive(Debug, Clone)]
pub struct ObjectStoreListOptions {
    pub prefix: Option<String>,
    pub next_token: Option<String>,
    pub max_keys: usize,
}

/// Read-only object listing abstraction for S3, GCS, and Azure Blob (`ObjectStoreReader`).
#[async_trait]
pub trait ObjectStoreReader: Send + Sync {
    async fn list_objects(
        &self,
        options: &ObjectStoreListOptions,
    ) -> Result<ObjectStoreListPage, String>;
}

/// Aggregated metadata for one watched path (`StoragePathReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePathReading {
    pub object_count: u64,
    pub size_in_bytes: u64,
    pub newest_object_at: Option<DateTime<Utc>>,
    pub is_complete: bool,
}

/// Lists up to [`MAX_OBJECTS_LISTED_PER_PATH`] objects under `prefix` (`readStoragePath`).
pub async fn read_storage_path(
    reader: &dyn ObjectStoreReader,
    prefix: &str,
) -> Result<StoragePathReading, String> {
    let mut reading = StoragePathReading {
        object_count: 0,
        size_in_bytes: 0,
        newest_object_at: None,
        is_complete: true,
    };
    let mut next_token: Option<String> = None;

    loop {
        let page = reader
            .list_objects(&ObjectStoreListOptions {
                prefix: (!prefix.is_empty()).then(|| prefix.to_string()),
                next_token: next_token.clone(),
                max_keys: OBJECTS_PER_PAGE,
            })
            .await?;

        for obj in page.objects {
            reading.object_count += 1;
            reading.size_in_bytes = reading.size_in_bytes.saturating_add(obj.size_in_bytes);
            if let Some(lm) = obj.last_modified {
                if reading.newest_object_at.is_none_or(|cur| lm > cur) {
                    reading.newest_object_at = Some(lm);
                }
            }
        }

        next_token = page.next_token;
        if next_token.is_some() && reading.object_count as usize >= MAX_OBJECTS_LISTED_PER_PATH {
            reading.is_complete = false;
            break;
        }
        if next_token.is_none() {
            break;
        }
    }

    Ok(reading)
}

/// Converts a [`StoragePathReading`] into a [`CollectedTable`] (`toStoragePathTable`).
pub fn to_storage_path_table(
    container: &str,
    prefix: &str,
    reading: &StoragePathReading,
    now: DateTime<Utc>,
) -> CollectedTable {
    let seconds_since_change = reading.newest_object_at.map(|newest| {
        let diff = (now - newest).num_seconds();
        if diff > 0 {
            diff as u64
        } else {
            0
        }
    });
    CollectedTable {
        schema: container.to_string(),
        name: if prefix.is_empty() {
            "/".to_string()
        } else {
            prefix.to_string()
        },
        kind: asset_kind::STORAGE_PATH.to_string(),
        estimated_rows: reading.is_complete.then_some(reading.object_count),
        size_in_bytes: reading.is_complete.then_some(reading.size_in_bytes),
        write_count: None,
        seconds_since_change,
        read_count: None,
        seconds_since_read: None,
        columns: None,
        columns_are_inferred: false,
        is_change_time_from_data: false,
        columns_not_read: false,
        entity_set_name: None,
    }
}

/// Collects all watched paths of one cloud bucket into a [`TableHealthSnapshot`]
/// (`collectStoragePaths`).
pub async fn collect_storage_paths<F>(
    kind: Option<&str>,
    store_name: &str,
    paths: &[String],
    mut open_reader: F,
    now: DateTime<Utc>,
) -> TableHealthSnapshot
where
    F: FnMut(&str) -> Result<Box<dyn ObjectStoreReader>, String>,
{
    let mut tables = Vec::new();
    let mut warnings = Vec::new();
    let mut is_complete = true;

    for path in paths {
        let Some(target) = read_storage_path_target(kind, store_name, path) else {
            warnings.push(format!("{path} names no container."));
            continue;
        };

        let reader = match open_reader(&target.container) {
            Ok(r) => r,
            Err(err) => {
                is_complete = false;
                warnings.push(format!("{path} could not be listed: {err}"));
                continue;
            }
        };

        match read_storage_path(reader.as_ref(), &target.prefix).await {
            Ok(reading) => {
                if !reading.is_complete {
                    warnings.push(format!(
                        "{path} holds more than {MAX_OBJECTS_LISTED_PER_PATH} objects, so its count, size and newest object are not exact. Name a narrower path."
                    ));
                } else if reading.object_count == 0 {
                    warnings.push(format!("{path} holds no objects."));
                }
                tables.push(to_storage_path_table(
                    &target.container,
                    &target.prefix,
                    &reading,
                    now,
                ));
            }
            Err(err) => {
                is_complete = false;
                warnings.push(format!("{path} could not be listed: {err}"));
            }
        }
    }

    TableHealthSnapshot {
        engine: "storage".to_string(),
        collected_at: now,
        tables,
        is_complete,
        warnings,
        target: None,
        check_results: None,
        seconds_since_stats_reset: None,
        lineage: None,
        is_view_lineage_complete: false,
        spend: None,
        skipped_tables: None,
        unwatched_tables: None,
    }
}

// ============================================================================
// Cloud object store readers: AWS S3, Google Cloud Storage, Azure Blob Storage
// ============================================================================

/// Inputs required to open a cloud [`ObjectStoreReader`].
pub struct CloudObjectStoreRequest<'a> {
    pub kind: &'a str,
    pub settings: &'a ConnectionSettings,
    pub store_name: &'a str,
    pub container: &'a str,
    pub region: Option<&'a str>,
    pub account_number: Option<&'a str>,
    pub transport: Arc<dyn ConnectorTransport>,
    pub env: Option<&'a EnvSource>,
}

impl std::fmt::Debug for CloudObjectStoreRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudObjectStoreRequest")
            .field("kind", &self.kind)
            .field("store_name", &self.store_name)
            .field("container", &self.container)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// Opens a concrete cloud [`ObjectStoreReader`] from decrypted [`ConnectionSettings`].
pub fn open_cloud_object_store_reader(
    req: CloudObjectStoreRequest<'_>,
) -> Result<Box<dyn ObjectStoreReader>, String> {
    match req.kind {
        "AWS S3 Bucket" => Ok(Box::new(AwsS3ObjectStoreReader::new(
            req.settings.clone(),
            req.store_name,
            req.region.unwrap_or("us-east-1"),
            req.account_number.unwrap_or(""),
            req.transport,
            req.env.cloned(),
        )?)),
        "Google Cloud Storage Bucket" => Ok(Box::new(GcsObjectStoreReader::new(
            req.settings,
            req.store_name,
            req.transport,
        )?)),
        "Azure Storage Account" => Ok(Box::new(AzureBlobObjectStoreReader::new(
            req.settings,
            req.store_name,
            req.container,
            req.transport,
        )?)),
        other => Err(format!("Unsupported object store kind: {other}")),
    }
}

// ---------------- AWS S3 ----------------

fn is_s3_bucket_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=63).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
        && !name.contains("..")
}

fn is_account_id(value: &str) -> bool {
    value.len() == 12 && value.bytes().all(|b| b.is_ascii_digit())
}

fn aws_role_for_account(role_arn: &str, account: &str) -> String {
    let Some(idx) = role_arn.find(":role/") else {
        return role_arn.to_string();
    };
    let partition = role_arn.split(':').nth(1).unwrap_or("aws");
    format!(
        "arn:{partition}:iam::{account}:role/{}",
        &role_arn[idx + ":role/".len()..]
    )
}

fn aws_s3_host(region: &str) -> String {
    let suffix = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("s3.{region}.{suffix}")
}

fn aws_sts_host(region: &str) -> String {
    let suffix = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("sts.{region}.{suffix}")
}

fn decode_s3_url_key(value: &str) -> String {
    let with_spaces = value.replace('+', " ");
    percent_decode_str(&with_spaces)
        .decode_utf8_lossy()
        .into_owned()
}

fn unquote_etag(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value)
        .to_string()
}

fn encode_aws_query_param(value: &str) -> String {
    const AWS_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(value, AWS_ENCODE_SET).to_string()
}

/// AWS S3 `ListObjectsV2` reader over [`ConnectorTransport`].
pub struct AwsS3ObjectStoreReader {
    settings: ConnectionSettings,
    bucket: String,
    region: String,
    account_number: String,
    transport: Arc<dyn ConnectorTransport>,
    env: Option<EnvSource>,
    cached_credentials: Mutex<Option<(AwsCredentials, i64)>>,
}

impl AwsS3ObjectStoreReader {
    pub fn new(
        settings: ConnectionSettings,
        bucket: &str,
        region: &str,
        account_number: &str,
        transport: Arc<dyn ConnectorTransport>,
        env: Option<EnvSource>,
    ) -> Result<Self, String> {
        let bucket = bucket.trim().to_string();
        let region = region.trim().to_lowercase();
        if !is_s3_bucket_name(&bucket) {
            return Err(format!(
                "\"{}\" is not an S3 bucket name.",
                clamp_utf16(&bucket, 70)
            ));
        }
        if !is_aws_region(&region) {
            return Err(format!(
                "\"{}\" is not an AWS Region.",
                clamp_utf16(&region, 40)
            ));
        }
        Ok(Self {
            settings,
            bucket,
            region,
            account_number: account_number.trim().to_string(),
            transport,
            env,
            cached_credentials: Mutex::new(None),
        })
    }

    fn server_aws_credentials(&self) -> Option<AwsCredentials> {
        let read_pair = |k1: &str, k2: &str, k3: Option<&str>| -> Option<AwsCredentials> {
            let get = |name: &str| -> Option<String> {
                if let Some(env) = &self.env {
                    env.get_non_empty(name)
                } else {
                    std::env::var(name)
                        .ok()
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                }
            };
            let ak = get(k1)?;
            let sk = get(k2)?;
            let st = k3.and_then(get);
            Some(AwsCredentials {
                access_key_id: ak,
                secret_access_key: sk,
                session_token: st,
            })
        };
        read_pair(
            "CLOUD_CONNECT_AWS_ACCESS_KEY_ID",
            "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY",
            None,
        )
        .or_else(|| {
            read_pair(
                "AWS_ACCESS_KEY_ID",
                "AWS_SECRET_ACCESS_KEY",
                Some("AWS_SESSION_TOKEN"),
            )
        })
    }

    async fn assume_role(&self, role_arn: &str) -> Result<(AwsCredentials, i64), String> {
        let server_creds = self.server_aws_credentials().ok_or_else(|| {
            "This OneUptime has no AWS identity to sign in to the role with: no Cloud Connect access key is set. Connect with an access key instead.".to_string()
        })?;

        let sts_region = if self.region.starts_with("cn-") {
            "cn-north-1"
        } else if self.region.starts_with("us-gov-") {
            "us-gov-west-1"
        } else {
            "us-east-1"
        };
        let project_id = self.settings.project_id.to_string();
        let external_id = external_id_for_project(&project_id);
        let session_name = role_session_name(&self.settings.connection_id.to_string());

        // First probe with a wrong external ID & deny-all session policy to verify the role
        // enforces the project's external ID (matching Node's AwsSts external-ID check).
        let probe_params = vec![
            ("Action", "AssumeRole".to_string()),
            ("Version", "2011-06-15".to_string()),
            ("RoleArn", role_arn.to_string()),
            ("RoleSessionName", session_name.clone()),
            ("ExternalId", "oneuptime-external-id-check".to_string()),
            ("DurationSeconds", "900".to_string()),
            (
                "Policy",
                r#"{"Version":"2012-10-17","Statement":[{"Effect":"Deny","Action":"*","Resource":"*"}]}"#
                    .to_string(),
            ),
        ];
        let probe_resp = self
            .send_sts(&server_creds, sts_region, &probe_params)
            .await?;
        if (200..300).contains(&probe_resp.status) {
            return Err(role_without_external_id_message(&project_id));
        }

        let params = vec![
            ("Action", "AssumeRole".to_string()),
            ("Version", "2011-06-15".to_string()),
            ("RoleArn", role_arn.to_string()),
            ("RoleSessionName", session_name),
            ("ExternalId", external_id),
            ("DurationSeconds", "3600".to_string()),
        ];
        let resp = self.send_sts(&server_creds, sts_region, &params).await?;
        if !(200..300).contains(&resp.status) {
            let code = aws_error_code_of(&resp.body_text);
            let msg = read_tag(&resp.body_text, "Message");
            return Err(format!(
                "AWS STS refused to assume role ({}{}): {}",
                resp.status,
                if code.is_empty() {
                    String::new()
                } else {
                    format!(", {code}")
                },
                if msg.is_empty() {
                    read_body_text(&resp.body_text)
                } else {
                    msg
                }
            ));
        }
        let access_key_id = read_tag(&resp.body_text, "AccessKeyId");
        let secret_access_key = read_tag(&resp.body_text, "SecretAccessKey");
        let session_token = read_tag(&resp.body_text, "SessionToken");
        if access_key_id.is_empty() || secret_access_key.is_empty() {
            return Err("AWS did not return credentials for the role.".to_string());
        }
        let expires_at = DateTime::parse_from_rfc3339(&read_tag(&resp.body_text, "Expiration"))
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|_| Utc::now().timestamp_millis() + 3_600_000);
        Ok((
            AwsCredentials {
                access_key_id,
                secret_access_key,
                session_token: (!session_token.is_empty()).then_some(session_token),
            },
            expires_at,
        ))
    }

    async fn send_sts(
        &self,
        credentials: &AwsCredentials,
        sts_region: &str,
        params: &[(&str, String)],
    ) -> Result<HttpResponse, String> {
        let form = params
            .iter()
            .map(|(k, v)| format!("{k}={}", encode_aws_query_param(v)))
            .collect::<Vec<_>>()
            .join("&");
        let host = aws_sts_host(sts_region);
        let url = format!("https://{host}/");
        let extra = [
            (
                "content-type",
                "application/x-www-form-urlencoded; charset=utf-8",
            ),
            ("accept", "application/xml"),
        ];
        let signed = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: "/",
            query: &[],
            headers: &extra,
            body: form.as_bytes(),
            access_key_id: &credentials.access_key_id,
            secret_access_key: &credentials.secret_access_key,
            session_token: credentials.session_token.as_deref(),
            region: sts_region,
            service: "sts",
            now: Utc::now(),
        });
        let mut req = HttpRequest::new(Method::POST, url, REQUEST_TIMEOUT);
        req.headers = signed;
        req.body = Some(HttpBody::Text(form));
        self.transport.send(req).await.map_err(|e| e.to_string())
    }

    async fn credentials(&self) -> Result<AwsCredentials, String> {
        let auth_method = self.settings.config_text("authMethod");
        let role_arn_raw = self.settings.config_text("roleArn");
        let is_role =
            auth_method == "role" || (!role_arn_raw.is_empty() && auth_method != "accessKey");
        if !is_role {
            let access_key_id = {
                let c = self.settings.config_text("accessKeyId");
                if c.is_empty() {
                    self.settings.secret_text("accessKeyId")
                } else {
                    c
                }
            };
            let secret_access_key = self.settings.secret_text("secretAccessKey");
            if access_key_id.is_empty() || secret_access_key.is_empty() {
                return Err("AWS access key ID and secret access key are required.".to_string());
            }
            return Ok(AwsCredentials {
                access_key_id,
                secret_access_key,
                session_token: None,
            });
        }

        if !is_role_arn(&role_arn_raw) {
            return Err(
                "Role ARN must be an IAM role ARN such as arn:aws:iam::123456789012:role/OneUptimeReadOnly."
                    .to_string(),
            );
        }
        let mut guard = self.cached_credentials.lock().await;
        if let Some((creds, exp)) = guard.as_ref() {
            if *exp - 300_000 > Utc::now().timestamp_millis() {
                return Ok(creds.clone());
            }
        }
        let is_org = self.settings.config_text("readScope") == "organization";
        let role_arn = if is_org && is_account_id(&self.account_number) {
            aws_role_for_account(&role_arn_raw, &self.account_number)
        } else {
            role_arn_raw
        };
        let (creds, exp) = self.assume_role(&role_arn).await?;
        *guard = Some((creds.clone(), exp));
        Ok(creds)
    }
}

#[async_trait]
impl ObjectStoreReader for AwsS3ObjectStoreReader {
    async fn list_objects(
        &self,
        options: &ObjectStoreListOptions,
    ) -> Result<ObjectStoreListPage, String> {
        let creds = self.credentials().await?;
        let max_keys = options.max_keys.clamp(1, 1_000);
        let mut params = vec![
            ("encoding-type", "url".to_string()),
            ("list-type", "2".to_string()),
            ("max-keys", max_keys.to_string()),
        ];
        if let Some(prefix) = &options.prefix {
            if !prefix.is_empty() {
                params.push(("prefix", prefix.clone()));
            }
        }
        if let Some(token) = &options.next_token {
            if !token.is_empty() {
                params.push(("continuation-token", token.clone()));
            }
        }
        params.sort_by(|a, b| a.0.cmp(b.0));
        let query = params
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    encode_aws_query_param(k),
                    encode_aws_query_param(v)
                )
            })
            .collect::<Vec<_>>()
            .join("&");

        let host = aws_s3_host(&self.region);
        let path = format!("/{}", self.bucket);
        let url = format!("https://{host}{path}?{query}");
        let mut retry =
            DataSourceHttpRetry::new(Arc::clone(&self.transport), classify_aws_answer, "AWS S3");
        let region = self.region.clone();
        let params_owned = params.clone();
        let exchange = retry
            .exchange(true, false, |_| {
                let creds = creds.clone();
                let host = host.clone();
                let path = path.clone();
                let params_owned = params_owned.clone();
                let url = url.clone();
                let region = region.clone();
                async move {
                    let query_refs: Vec<(&str, &str)> =
                        params_owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
                    let signed = sign_aws_request(&AwsSignInput {
                        method: "GET",
                        host: &host,
                        path: &path,
                        query: &query_refs,
                        headers: &[],
                        body: b"",
                        access_key_id: &creds.access_key_id,
                        secret_access_key: &creds.secret_access_key,
                        session_token: creds.session_token.as_deref(),
                        region: &region,
                        service: "s3",
                        now: Utc::now(),
                    });
                    let mut req = HttpRequest::new(Method::GET, url, REQUEST_TIMEOUT);
                    req.headers = signed;
                    Ok(req)
                }
            })
            .await
            .map_err(|e| e.into_message())?;

        if !(200..300).contains(&exchange.response.status) {
            let code = aws_error_code_of(&exchange.response.body_text);
            let msg = read_tag(&exchange.response.body_text, "Message");
            let detail = if !msg.is_empty() {
                msg
            } else {
                read_body_text(&exchange.response.body_text)
            };
            let mut secrets = vec![creds.secret_access_key.clone()];
            if let Some(t) = creds.session_token {
                secrets.push(t);
            }
            let safe = redact_answer(&detail, &secrets);
            return Err(format!(
                "AWS S3 object list request failed (HTTP {}{}): {safe}",
                exchange.response.status,
                if code.is_empty() {
                    String::new()
                } else {
                    format!(", {code}")
                }
            ));
        }

        let xml = &exchange.response.body_text;
        let encoded = read_tag(xml, "EncodingType") == "url";
        let mut objects = Vec::new();
        for item in read_tags(xml, "Contents") {
            let written = xml_decoded(&read_tag(&item, "Key"));
            let key = if encoded {
                decode_s3_url_key(&written)
            } else {
                written
            };
            let storage_class = read_tag(&item, "StorageClass").to_uppercase();
            if key.is_empty() || S3_UNREADABLE_STORAGE_CLASSES.contains(&storage_class.as_str()) {
                continue;
            }
            let size_in_bytes = read_tag(&item, "Size").trim().parse::<u64>().unwrap_or(0);
            let last_modified =
                DateTime::parse_from_rfc3339(read_tag(&item, "LastModified").trim())
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc));
            let etag = {
                let e = unquote_etag(&xml_decoded(&read_tag(&item, "ETag")));
                (!e.is_empty()).then_some(e)
            };
            objects.push(ObjectStoreObject {
                key,
                size_in_bytes,
                last_modified,
                etag,
            });
        }
        let is_truncated = read_tag(xml, "IsTruncated").eq_ignore_ascii_case("true");
        let next = xml_decoded(&read_tag(xml, "NextContinuationToken"));
        Ok(ObjectStoreListPage {
            objects,
            next_token: (is_truncated && !next.is_empty()).then_some(next),
        })
    }
}

// ---------------- Google Cloud Storage ----------------

fn is_gcs_bucket_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=222).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
}

fn classify_google_storage_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status == 429 {
        return Some(HttpRetryVerdict::throttled());
    }
    if matches!(response.status, 408 | 500 | 502 | 503 | 504) {
        return Some(HttpRetryVerdict::unavailable());
    }
    None
}

/// Google Cloud Storage `objects.list` reader over [`ConnectorTransport`].
pub struct GcsObjectStoreReader {
    account: ServiceAccount,
    bucket: String,
    transport: Arc<dyn ConnectorTransport>,
    cached_token: Mutex<Option<(String, i64)>>,
}

impl GcsObjectStoreReader {
    pub fn new(
        settings: &ConnectionSettings,
        bucket: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, String> {
        let bucket = bucket.trim().to_string();
        if !is_gcs_bucket_name(&bucket) {
            return Err(format!(
                "\"{}\" is not a Google Cloud Storage bucket name.",
                clamp_utf16(&bucket, 70)
            ));
        }
        let raw_json = {
            let s = settings.secret_text("serviceAccountJson");
            if s.is_empty() {
                settings.secret_text("serviceAccountKey")
            } else {
                s
            }
        };
        if raw_json.is_empty() {
            return Err("Service account key (JSON) is required.".to_string());
        }
        let account = ServiceAccount::read(&raw_json).map_err(|e| e.to_string())?;
        Ok(Self {
            account,
            bucket,
            transport,
            cached_token: Mutex::new(None),
        })
    }

    async fn access_token(&self) -> Result<String, String> {
        let mut guard = self.cached_token.lock().await;
        if let Some((tok, exp)) = guard.as_ref() {
            if *exp - 60_000 > Utc::now().timestamp_millis() {
                return Ok(tok.clone());
            }
        }
        let (_assertion, req) = self
            .account
            .exchange(GCS_READ_SCOPE, None, Utc::now(), REQUEST_TIMEOUT)
            .map_err(|e| e.to_string())?;
        let resp = self.transport.send(req).await.map_err(|e| e.to_string())?;
        let parsed: Value = serde_json::from_str(&resp.body_text).unwrap_or(Value::Null);
        let token = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if !(200..300).contains(&resp.status) || token.is_empty() {
            let msg = parsed
                .get("error_description")
                .or_else(|| parsed.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("token request failed");
            return Err(format!(
                "Google Cloud Storage sign-in failed (HTTP {}): {msg}",
                resp.status
            ));
        }
        let expires_in = parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600);
        let exp = Utc::now().timestamp_millis() + expires_in * 1000;
        *guard = Some((token.clone(), exp));
        Ok(token)
    }
}

#[async_trait]
impl ObjectStoreReader for GcsObjectStoreReader {
    async fn list_objects(
        &self,
        options: &ObjectStoreListOptions,
    ) -> Result<ObjectStoreListPage, String> {
        let token = self.access_token().await?;
        let max_results = options.max_keys.clamp(1, 1_000);
        let mut query_parts = vec![
            format!("maxResults={max_results}"),
            format!(
                "fields={}",
                utf8_percent_encode("items(name,size,updated,etag),nextPageToken", URI_COMPONENT)
            ),
        ];
        if let Some(prefix) = &options.prefix {
            if !prefix.is_empty() {
                query_parts.push(format!(
                    "prefix={}",
                    utf8_percent_encode(prefix, URI_COMPONENT)
                ));
            }
        }
        if let Some(page_token) = &options.next_token {
            if !page_token.is_empty() {
                query_parts.push(format!(
                    "pageToken={}",
                    utf8_percent_encode(page_token, URI_COMPONENT)
                ));
            }
        }
        let url = format!(
            "https://storage.googleapis.com/storage/v1/b/{}/o?{}",
            utf8_percent_encode(&self.bucket, URI_COMPONENT),
            query_parts.join("&")
        );
        let mut retry = DataSourceHttpRetry::new(
            Arc::clone(&self.transport),
            classify_google_storage_answer,
            "Google Cloud Storage",
        );
        let exchange = retry
            .exchange(true, false, |_| {
                let url = url.clone();
                let token = token.clone();
                async move {
                    let req = HttpRequest::new(Method::GET, url, REQUEST_TIMEOUT)
                        .header("Authorization", format!("Bearer {token}"))
                        .header("Accept", "application/json");
                    Ok(req)
                }
            })
            .await
            .map_err(|e| e.into_message())?;

        if !(200..300).contains(&exchange.response.status) {
            let parsed: Value =
                serde_json::from_str(&exchange.response.body_text).unwrap_or(Value::Null);
            let msg = parsed
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| read_body_text(&exchange.response.body_text));
            return Err(format!(
                "Google Cloud Storage objects list request failed (HTTP {}): {}",
                exchange.response.status,
                redact_answer(&msg, &[token])
            ));
        }

        let parsed: Value =
            serde_json::from_str(&exchange.response.body_text).unwrap_or(Value::Null);
        let mut objects = Vec::new();
        if let Some(items) = parsed.get("items").and_then(Value::as_array) {
            for item in items {
                let key = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if key.is_empty() {
                    continue;
                }
                let size_in_bytes = item
                    .get("size")
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                    })
                    .unwrap_or(0);
                let last_modified = item
                    .get("updated")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                let etag = item
                    .get("etag")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                objects.push(ObjectStoreObject {
                    key,
                    size_in_bytes,
                    last_modified,
                    etag,
                });
            }
        }
        let next_token = parsed
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok(ObjectStoreListPage {
            objects,
            next_token,
        })
    }
}

// ---------------- Azure Blob Storage ----------------

fn is_azure_storage_account_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=24).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_azure_container_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=63).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !name.contains("--")
}

fn classify_azure_storage_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status == 429 {
        return Some(HttpRetryVerdict::throttled());
    }
    if matches!(response.status, 408 | 500 | 502 | 503 | 504) {
        return Some(HttpRetryVerdict::unavailable());
    }
    None
}

fn parse_azure_date(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc2822(trimmed)
        .or_else(|_| DateTime::parse_from_rfc3339(trimmed))
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Azure Blob Storage `List Blobs` reader over [`ConnectorTransport`].
pub struct AzureBlobObjectStoreReader {
    tenant_id: String,
    client_id: String,
    client_secret: String,
    us_gov: bool,
    account_name: String,
    container_name: String,
    transport: Arc<dyn ConnectorTransport>,
    cached_token: Mutex<Option<(String, i64)>>,
}

impl AzureBlobObjectStoreReader {
    pub fn new(
        settings: &ConnectionSettings,
        account_name: &str,
        container_name: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, String> {
        let account_name = account_name.trim().to_lowercase();
        let container_name = container_name.trim().to_lowercase();
        if !is_azure_storage_account_name(&account_name) {
            return Err(format!(
                "\"{}\" is not an Azure Storage account name.",
                clamp_utf16(&account_name, 40)
            ));
        }
        if !is_azure_container_name(&container_name) {
            return Err(format!(
                "\"{}\" is not an Azure Blob container name.",
                clamp_utf16(&container_name, 70)
            ));
        }
        let tenant_id = settings.config_text("tenantId");
        let client_id = settings.config_text("clientId");
        let client_secret = settings.secret_text("clientSecret");
        if tenant_id.is_empty() || client_id.is_empty() || client_secret.is_empty() {
            return Err(
                "Azure cloud connection requires tenantId, clientId, and clientSecret.".to_string(),
            );
        }
        let cloud = settings.config_text("cloud").to_lowercase();
        let us_gov = cloud == "usgov" || cloud == "usgovernment";
        Ok(Self {
            tenant_id,
            client_id,
            client_secret,
            us_gov,
            account_name,
            container_name,
            transport,
            cached_token: Mutex::new(None),
        })
    }

    async fn access_token(&self) -> Result<String, String> {
        let mut guard = self.cached_token.lock().await;
        if let Some((tok, exp)) = guard.as_ref() {
            if *exp - 60_000 > Utc::now().timestamp_millis() {
                return Ok(tok.clone());
            }
        }
        let login_host = if self.us_gov {
            "login.microsoftonline.us"
        } else {
            "login.microsoftonline.com"
        };
        let url = format!(
            "https://{login_host}/{}/oauth2/v2.0/token",
            utf8_percent_encode(&self.tenant_id, URI_COMPONENT)
        );
        let mut req = HttpRequest::new(Method::POST, url, REQUEST_TIMEOUT)
            .header("Accept", "application/json");
        req.body = Some(HttpBody::Form(vec![
            ("grant_type".to_string(), "client_credentials".to_string()),
            ("client_id".to_string(), self.client_id.clone()),
            ("client_secret".to_string(), self.client_secret.clone()),
            ("scope".to_string(), AZURE_STORAGE_SCOPE.to_string()),
        ]));

        let resp = self.transport.send(req).await.map_err(|e| e.to_string())?;
        let parsed: Value = serde_json::from_str(&resp.body_text).unwrap_or(Value::Null);
        let token = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if !(200..300).contains(&resp.status) || token.is_empty() {
            let msg = parsed
                .get("error_description")
                .or_else(|| parsed.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("token request failed");
            return Err(format!(
                "Microsoft Entra ID did not sign the app in for Azure Storage (HTTP {}): {}",
                resp.status,
                redact_answer(msg, std::slice::from_ref(&self.client_secret))
            ));
        }
        let expires_in = parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600);
        let exp = Utc::now().timestamp_millis() + expires_in * 1000;
        *guard = Some((token.clone(), exp));
        Ok(token)
    }
}

#[async_trait]
impl ObjectStoreReader for AzureBlobObjectStoreReader {
    async fn list_objects(
        &self,
        options: &ObjectStoreListOptions,
    ) -> Result<ObjectStoreListPage, String> {
        let token = self.access_token().await?;
        let suffix = if self.us_gov {
            "core.usgovcloudapi.net"
        } else {
            "core.windows.net"
        };
        let max_results = options.max_keys.clamp(1, 5_000);
        let mut query = vec![
            "restype=container".to_string(),
            "comp=list".to_string(),
            format!("maxresults={max_results}"),
        ];
        if let Some(prefix) = &options.prefix {
            if !prefix.is_empty() {
                query.push(format!(
                    "prefix={}",
                    utf8_percent_encode(prefix, URI_COMPONENT)
                ));
            }
        }
        if let Some(marker) = &options.next_token {
            if !marker.is_empty() {
                query.push(format!(
                    "marker={}",
                    utf8_percent_encode(marker, URI_COMPONENT)
                ));
            }
        }
        let url = format!(
            "https://{}.blob.{suffix}/{}?{}",
            self.account_name,
            utf8_percent_encode(&self.container_name, URI_COMPONENT),
            query.join("&")
        );

        let mut retry = DataSourceHttpRetry::new(
            Arc::clone(&self.transport),
            classify_azure_storage_answer,
            "Azure Storage",
        );
        let exchange = retry
            .exchange(true, false, |_| {
                let url = url.clone();
                let token = token.clone();
                async move {
                    let req = HttpRequest::new(Method::GET, url, REQUEST_TIMEOUT)
                        .header("Authorization", format!("Bearer {token}"))
                        .header("x-ms-version", AZURE_STORAGE_SERVICE_VERSION);
                    Ok(req)
                }
            })
            .await
            .map_err(|e| e.into_message())?;

        if !(200..300).contains(&exchange.response.status) {
            let code = read_tag(&exchange.response.body_text, "Code");
            let msg = read_tag(&exchange.response.body_text, "Message");
            let detail = if !msg.is_empty() {
                msg
            } else {
                read_body_text(&exchange.response.body_text)
            };
            let safe = redact_answer(&detail, &[self.client_secret.clone(), token]);
            return Err(format!(
                "Azure Storage list blobs request failed (HTTP {}{}): {safe}",
                exchange.response.status,
                if code.is_empty() {
                    String::new()
                } else {
                    format!(", {code}")
                }
            ));
        }

        let xml = &exchange.response.body_text;
        let mut objects = Vec::new();
        for blob in read_tags(xml, "Blob") {
            let key = xml_decoded(&read_tag(&blob, "Name"));
            let props = read_tag(&blob, "Properties");
            if key.is_empty() || read_tag(&props, "ResourceType").eq_ignore_ascii_case("directory")
            {
                continue;
            }
            let size_in_bytes = read_tag(&props, "Content-Length")
                .trim()
                .parse::<u64>()
                .unwrap_or(0);
            let last_modified = parse_azure_date(&read_tag(&props, "Last-Modified"));
            let etag = {
                let e = xml_decoded(&read_tag(&props, "Etag"));
                (!e.is_empty()).then_some(e)
            };
            objects.push(ObjectStoreObject {
                key,
                size_in_bytes,
                last_modified,
                etag,
            });
        }
        let next_marker = xml_decoded(&read_tag(xml, "NextMarker"));
        Ok(ObjectStoreListPage {
            objects,
            next_token: (!next_marker.is_empty()).then_some(next_marker),
        })
    }
}

impl std::fmt::Debug for AwsS3ObjectStoreReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsS3ObjectStoreReader")
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for GcsObjectStoreReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GcsObjectStoreReader")
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AzureBlobObjectStoreReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureBlobObjectStoreReader")
            .field("account_name", &self.account_name)
            .field("container_name", &self.container_name)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer as _;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::RsaKeyPair;
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine as _;
    use ou_security_connectors::testing::{answer, timed_out, FakeApi};
    use serde_json::{json, Map};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    #[test]
    fn normalizes_watched_paths_and_targets() {
        let paths = read_watched_paths(Some(" /exports/daily/ \nexports/daily/\n\n/raw/events/"));
        assert_eq!(paths, vec!["exports/daily/", "raw/events/"]);
        assert_eq!(
            read_storage_path_target(Some("Azure Storage Account"), "acct", "landing/daily/2026/"),
            Some(StoragePathTarget {
                container: "landing".to_string(),
                prefix: "daily/2026/".to_string(),
            })
        );
        assert_eq!(
            read_storage_path_target(Some("AWS S3 Bucket"), "my-bucket", "exports/"),
            Some(StoragePathTarget {
                container: "my-bucket".to_string(),
                prefix: "exports/".to_string(),
            })
        );
    }

    #[tokio::test]
    async fn collects_s3_watched_paths_skipping_glacier_and_recording_newest() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult>
  <EncodingType>url</EncodingType>
  <IsTruncated>false</IsTruncated>
  <Contents>
    <Key>exports/part+1.parquet</Key>
    <LastModified>2026-06-01T11:50:00Z</LastModified>
    <ETag>"abc"</ETag>
    <Size>1024</Size>
    <StorageClass>STANDARD</StorageClass>
  </Contents>
  <Contents>
    <Key>exports/archived.parquet</Key>
    <LastModified>2026-06-01T11:59:00Z</LastModified>
    <Size>9999</Size>
    <StorageClass>GLACIER</StorageClass>
  </Contents>
</ListBucketResult>"#;
        let mock: Arc<dyn ConnectorTransport> =
            FakeApi::new(move |_req, _before| Ok(HttpResponse::new(200, xml, BTreeMap::new())));

        let mut secrets = Map::new();
        secrets.insert("accessKeyId".to_string(), json!("AKIA123456"));
        secrets.insert("secretAccessKey".to_string(), json!("SECRET123456"));
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".to_string(),
            config: Map::new(),
            secrets,
        };
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        let snap = collect_storage_paths(
            Some("AWS S3 Bucket"),
            "analytics-bucket",
            &["exports/".to_string()],
            |container| {
                open_cloud_object_store_reader(CloudObjectStoreRequest {
                    kind: "AWS S3 Bucket",
                    settings: &settings,
                    store_name: "analytics-bucket",
                    container,
                    region: Some("us-east-1"),
                    account_number: None,
                    transport: Arc::clone(&mock),
                    env: None,
                })
            },
            now,
        )
        .await;

        assert_eq!(snap.engine, "storage");
        assert!(snap.is_complete);
        assert!(snap.warnings.is_empty());
        assert_eq!(snap.tables.len(), 1);
        assert_eq!(snap.tables[0].schema, "analytics-bucket");
        assert_eq!(snap.tables[0].name, "exports/");
        assert_eq!(snap.tables[0].kind, asset_kind::STORAGE_PATH);
        assert_eq!(snap.tables[0].estimated_rows, Some(1));
        assert_eq!(snap.tables[0].size_in_bytes, Some(1024));
        assert_eq!(snap.tables[0].seconds_since_change, Some(600));
    }

    #[tokio::test]
    async fn collects_azure_blob_watched_paths_skipping_directories() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<EnumerationResults>
  <Blobs>
    <Blob>
      <Name>daily</Name>
      <Properties><ResourceType>directory</ResourceType><Content-Length>0</Content-Length></Properties>
    </Blob>
    <Blob>
      <Name>daily/data.csv</Name>
      <Properties>
        <Last-Modified>Mon, 01 Jun 2026 11:55:00 GMT</Last-Modified>
        <Content-Length>2048</Content-Length>
        <Etag>0x8D</Etag>
      </Properties>
    </Blob>
  </Blobs>
  <NextMarker />
</EnumerationResults>"#;
        let transport: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
            if req.url.contains("/oauth2/v2.0/token") {
                Ok(answer(
                    200,
                    &json!({ "access_token": "az-tok", "expires_in": 3600 }),
                ))
            } else {
                Ok(HttpResponse::new(200, xml, BTreeMap::new()))
            }
        });
        let mut config = Map::new();
        config.insert("tenantId".to_string(), json!("contoso.onmicrosoft.com"));
        config.insert(
            "clientId".to_string(),
            json!("11111111-2222-3333-4444-555555555555"),
        );
        let mut secrets = Map::new();
        secrets.insert("clientSecret".to_string(), json!("az-secret"));
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".to_string(),
            config,
            secrets,
        };
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        let snap = collect_storage_paths(
            Some("Azure Storage Account"),
            "contosodata",
            &["landing/daily/".to_string()],
            |container| {
                open_cloud_object_store_reader(CloudObjectStoreRequest {
                    kind: "Azure Storage Account",
                    settings: &settings,
                    store_name: "contosodata",
                    container,
                    region: None,
                    account_number: None,
                    transport: Arc::clone(&transport),
                    env: None,
                })
            },
            now,
        )
        .await;

        assert!(snap.is_complete);
        assert_eq!(snap.tables.len(), 1);
        assert_eq!(snap.tables[0].schema, "landing");
        assert_eq!(snap.tables[0].name, "daily/");
        assert_eq!(snap.tables[0].estimated_rows, Some(1));
        assert_eq!(snap.tables[0].size_in_bytes, Some(2048));
        assert_eq!(snap.tables[0].seconds_since_change, Some(300));
    }

    #[tokio::test]
    async fn covers_s3_sts_assume_role_gcs_azure_gov_validation_and_warnings() {
        let empty_opts = || ObjectStoreListOptions {
            prefix: None,
            next_token: None,
            max_keys: 100,
        };
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        // Validation & helper edge cases.
        assert_eq!(aws_s3_host("cn-north-1"), "s3.cn-north-1.amazonaws.com.cn");
        assert_eq!(
            aws_sts_host("cn-north-1"),
            "sts.cn-north-1.amazonaws.com.cn"
        );
        assert_eq!(
            aws_role_for_account(
                "arn:aws-us-gov:iam::111122223333:role/ReadOnly",
                "999988887777"
            ),
            "arn:aws-us-gov:iam::999988887777:role/ReadOnly"
        );
        assert_eq!(
            aws_role_for_account("not-a-role", "123456789012"),
            "not-a-role"
        );
        assert!(parse_azure_date("").is_none());
        assert!(parse_azure_date("2026-06-01T12:00:00Z").is_some());
        assert!(
            classify_google_storage_answer(&HttpResponse::new(429, "", BTreeMap::new())).is_some()
        );
        assert!(
            classify_google_storage_answer(&HttpResponse::new(503, "", BTreeMap::new())).is_some()
        );
        assert!(
            classify_azure_storage_answer(&HttpResponse::new(429, "", BTreeMap::new())).is_some()
        );
        assert!(
            classify_azure_storage_answer(&HttpResponse::new(502, "", BTreeMap::new())).is_some()
        );
        assert!(read_watched_paths(None).is_empty());
        assert_eq!(
            read_storage_path_target(Some("Azure Storage Account"), "acct", ""),
            None
        );

        let dummy_transport: Arc<dyn ConnectorTransport> =
            FakeApi::new(|_, _| Ok(HttpResponse::new(200, "", BTreeMap::new())));
        let empty_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".to_string(),
            config: Map::new(),
            secrets: Map::new(),
        };
        let req = CloudObjectStoreRequest {
            kind: "Unknown",
            settings: &empty_settings,
            store_name: "bkt",
            container: "bkt",
            region: Some("us-east-1"),
            account_number: None,
            transport: Arc::clone(&dummy_transport),
            env: None,
        };
        assert!(format!("{req:?}").contains("Unknown"));
        assert!(open_cloud_object_store_reader(req).is_err());
        assert!(AwsS3ObjectStoreReader::new(
            empty_settings.clone(),
            "BAD_BUCKET",
            "us-east-1",
            "",
            Arc::clone(&dummy_transport),
            None
        )
        .is_err());
        assert!(AwsS3ObjectStoreReader::new(
            empty_settings.clone(),
            "good-bucket",
            "not a region!",
            "",
            Arc::clone(&dummy_transport),
            None
        )
        .is_err());
        assert!(
            GcsObjectStoreReader::new(&empty_settings, "BAD", Arc::clone(&dummy_transport))
                .is_err()
        );
        assert!(GcsObjectStoreReader::new(
            &empty_settings,
            "good-gcs-bucket",
            Arc::clone(&dummy_transport)
        )
        .is_err());
        assert!(AzureBlobObjectStoreReader::new(
            &empty_settings,
            "BAD!",
            "container",
            Arc::clone(&dummy_transport)
        )
        .is_err());
        assert!(AzureBlobObjectStoreReader::new(
            &empty_settings,
            "validacct",
            "BAD--CONT",
            Arc::clone(&dummy_transport)
        )
        .is_err());
        assert!(AzureBlobObjectStoreReader::new(
            &empty_settings,
            "validacct",
            "valid-cont",
            Arc::clone(&dummy_transport)
        )
        .is_err());

        // S3 role-assumption flows: missing server creds, bad roleArn, vulnerable role (probe succeeds),
        // STS 403 refusal, empty STS creds, and successful organization role assume + caching + pagination + S3 error!
        let mut role_cfg = Map::new();
        role_cfg.insert("authMethod".to_string(), json!("role"));
        role_cfg.insert("roleArn".to_string(), json!("not-an-arn"));
        let bad_role_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".to_string(),
            config: role_cfg,
            secrets: Map::new(),
        };
        if let Ok(reader) = AwsS3ObjectStoreReader::new(
            bad_role_settings,
            "my-bucket",
            "us-east-1",
            "",
            Arc::clone(&dummy_transport),
            None,
        ) {
            assert!(format!("{reader:?}").contains("my-bucket"));
            assert!(reader.list_objects(&empty_opts()).await.is_err());
        }

        let mut org_cfg = Map::new();
        org_cfg.insert("authMethod".to_string(), json!("role"));
        org_cfg.insert(
            "roleArn".to_string(),
            json!("arn:aws:iam::111122223333:role/OneUptimeReadOnly"),
        );
        org_cfg.insert("readScope".to_string(), json!("organization"));
        let org_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".to_string(),
            config: org_cfg,
            secrets: Map::new(),
        };
        let env_empty = EnvSource::default();
        if let Ok(reader) = AwsS3ObjectStoreReader::new(
            org_settings.clone(),
            "my-bucket",
            "us-gov-west-1",
            "999988887777",
            Arc::clone(&dummy_transport),
            Some(env_empty),
        ) {
            // No server AWS credentials -> clear error.
            assert!(reader.list_objects(&empty_opts()).await.is_err());
        }

        let env_with_creds = EnvSource::from_pairs([
            ("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", "AKIATEST123456"),
            ("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "SECRETKEY123456"),
        ]);
        // Probe succeeds -> role doesn't enforce external ID -> refused!
        let probe_allows: Arc<dyn ConnectorTransport> = FakeApi::new(|_, _| {
            Ok(HttpResponse::new(
                200,
                "<AssumeRoleResponse/>",
                BTreeMap::new(),
            ))
        });
        if let Ok(reader) = AwsS3ObjectStoreReader::new(
            org_settings.clone(),
            "my-bucket",
            "cn-north-1",
            "999988887777",
            probe_allows,
            Some(env_with_creds.clone()),
        ) {
            assert!(reader.list_objects(&empty_opts()).await.is_err());
        }

        // Probe denied, real AssumeRole denied -> STS error.
        let sts_denied: Arc<dyn ConnectorTransport> = FakeApi::new(|_, _| {
            Ok(HttpResponse::new(
                403,
                "<ErrorResponse><Error><Code>AccessDenied</Code><Message>No access</Message></Error></ErrorResponse>",
                BTreeMap::new(),
            ))
        });
        if let Ok(reader) = AwsS3ObjectStoreReader::new(
            org_settings.clone(),
            "my-bucket",
            "us-east-1",
            "999988887777",
            sts_denied,
            Some(env_with_creds.clone()),
        ) {
            assert!(reader.list_objects(&empty_opts()).await.is_err());
        }

        // Probe denied, real AssumeRole succeeds -> caches creds across 2 pages (paginated S3).
        let sts_and_s3: Arc<dyn ConnectorTransport> = FakeApi::new(|req, before| {
            if req.url.contains("sts.") {
                if before == 0 {
                    Ok(HttpResponse::new(
                        403,
                        "<Error><Code>AccessDenied</Code></Error>",
                        BTreeMap::new(),
                    ))
                } else {
                    Ok(HttpResponse::new(
                        200,
                        "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                         <AccessKeyId>ASIA123</AccessKeyId><SecretAccessKey>TEMPSEC</SecretAccessKey>\
                         <SessionToken>TOK123</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration>\
                         </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                        BTreeMap::new(),
                    ))
                }
            } else if before == 0 {
                Ok(HttpResponse::new(
                    200,
                    "<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>p2</NextContinuationToken>\
                     <Contents><Key>a.parquet</Key><Size>10</Size><LastModified>2026-06-01T11:00:00Z</LastModified></Contents>\
                     </ListBucketResult>",
                    BTreeMap::new(),
                ))
            } else {
                Ok(HttpResponse::new(
                    200,
                    "<ListBucketResult><IsTruncated>false</IsTruncated>\
                     <Contents><Key>b.parquet</Key><Size>20</Size><LastModified>2026-06-01T11:30:00Z</LastModified></Contents>\
                     </ListBucketResult>",
                    BTreeMap::new(),
                ))
            }
        });
        if let Ok(reader) = AwsS3ObjectStoreReader::new(
            org_settings,
            "my-bucket",
            "us-east-1",
            "999988887777",
            sts_and_s3,
            Some(env_with_creds),
        ) {
            let reading = read_storage_path(&reader, "raw/").await;
            assert!(reading.is_ok());
            if let Ok(r) = reading {
                assert_eq!(r.object_count, 2);
                assert_eq!(r.size_in_bytes, 30);
                assert!(r.is_complete);
            }
        }

        // collect_storage_paths warnings: no container, open_reader error, empty path, list error!
        struct EmptyReader;
        #[async_trait]
        impl ObjectStoreReader for EmptyReader {
            async fn list_objects(
                &self,
                _o: &ObjectStoreListOptions,
            ) -> Result<ObjectStoreListPage, String> {
                Ok(ObjectStoreListPage {
                    objects: Vec::new(),
                    next_token: None,
                })
            }
        }
        struct FailingReader;
        #[async_trait]
        impl ObjectStoreReader for FailingReader {
            async fn list_objects(
                &self,
                _o: &ObjectStoreListOptions,
            ) -> Result<ObjectStoreListPage, String> {
                Err("boom".to_string())
            }
        }
        let snap = collect_storage_paths(
            Some("Azure Storage Account"),
            "acct",
            &[
                "   ".to_string(),
                "failopen/a/".to_string(),
                "empty/a/".to_string(),
                "faillist/a/".to_string(),
            ],
            |container| match container {
                "failopen" => Err("bad creds".to_string()),
                "empty" => Ok(Box::new(EmptyReader)),
                _ => Ok(Box::new(FailingReader)),
            },
            now,
        )
        .await;
        assert!(!snap.is_complete);
        assert_eq!(snap.warnings.len(), 4);
        assert_eq!(snap.tables.len(), 1);

        // GCS reader with real ephemeral RSA key: token cache, pagination, and HTTP error paths.
        if let Ok(pair) = RsaKeyPair::generate(KeySize::Rsa2048) {
            if let Ok(der) = pair.as_der() {
                let pem = format!(
                    "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                    B64.encode(der.as_ref())
                );
                let mut gcs_secrets = Map::new();
                gcs_secrets.insert(
                    "serviceAccountKey".to_string(),
                    json!(json!({
                        "client_email": "sa@proj.iam.gserviceaccount.com",
                        "private_key": pem,
                        "token_uri": "https://oauth2.googleapis.com/token"
                    })
                    .to_string()),
                );
                let gcs_settings = ConnectionSettings {
                    project_id: Uuid::new_v4(),
                    connection_id: Uuid::new_v4(),
                    provider: "gcp".to_string(),
                    config: Map::new(),
                    secrets: gcs_secrets,
                };
                let gcs_api: Arc<dyn ConnectorTransport> = FakeApi::new(|req, before| {
                    if req.url.contains("oauth2.googleapis.com") {
                        Ok(answer(
                            200,
                            &json!({"access_token": "gcs-tok", "expires_in": 3600}),
                        ))
                    } else if before == 0 {
                        Ok(answer(
                            200,
                            &json!({
                                "items": [{"name": "p/1.parquet", "size": "100", "updated": "2026-06-01T11:00:00Z", "etag": "e1"}],
                                "nextPageToken": "tok2"
                            }),
                        ))
                    } else {
                        Ok(answer(
                            403,
                            &json!({"error": {"message": "denied gcs-tok"}}),
                        ))
                    }
                });
                if let Ok(reader) =
                    GcsObjectStoreReader::new(&gcs_settings, "my-gcs-bucket", gcs_api)
                {
                    assert!(format!("{reader:?}").contains("my-gcs-bucket"));
                    // Page 1 succeeds, page 2 fails (exercising cached token + GCS HTTP error redaction).
                    assert!(read_storage_path(&reader, "p/").await.is_err());
                }

                // GCS token error.
                let gcs_tok_err: Arc<dyn ConnectorTransport> = FakeApi::new(|_, _| {
                    Ok(answer(401, &json!({"error_description": "invalid grant"})))
                });
                if let Ok(reader) =
                    GcsObjectStoreReader::new(&gcs_settings, "my-gcs-bucket", gcs_tok_err)
                {
                    assert!(reader.list_objects(&empty_opts()).await.is_err());
                }
            }
        }

        // Azure US Gov token failure + cached token + transport failure.
        let mut az_cfg = Map::new();
        az_cfg.insert("tenantId".to_string(), json!("contoso.onmicrosoft.us"));
        az_cfg.insert(
            "clientId".to_string(),
            json!("11111111-2222-3333-4444-555555555555"),
        );
        az_cfg.insert("cloud".to_string(), json!("usgov"));
        let mut az_sec = Map::new();
        az_sec.insert("clientSecret".to_string(), json!("az-gov-secret"));
        let az_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".to_string(),
            config: az_cfg,
            secrets: az_sec,
        };
        let az_fail: Arc<dyn ConnectorTransport> = FakeApi::new(|req, _| {
            if req.url.contains("oauth2") {
                Ok(answer(
                    401,
                    &json!({"error_description": "bad az-gov-secret"}),
                ))
            } else {
                Err(timed_out())
            }
        });
        if let Ok(reader) =
            AzureBlobObjectStoreReader::new(&az_settings, "govacct", "govcont", az_fail)
        {
            assert!(format!("{reader:?}").contains("govacct"));
            let err = reader.list_objects(&empty_opts()).await;
            assert!(err.is_err());
            if let Err(msg) = err {
                assert!(!msg.contains("az-gov-secret"));
            }
        }
    }
}
