//! Production external-service clients for `ControllerProber`, `CloudConnectionClient`,
//! and Device Management connections (`#14036`, `#14467`, `#14407`):
//! - `LiveControllerProber`: live Meraki Dashboard API v1 region-aware organization,
//!   network, and appliance probing for `test_connection` (`pass`/`warn`/`fail` contract,
//!   encrypted `secrets` column decryption), and `"Worker"` queue `read_now`.
//! - `LiveCloudConnectionClient`: live AWS STS SigV4, Azure Entra OAuth2 + ARM, and
//!   Google Cloud RS256 JWT + Cloud Monitoring probing for `test_connection` (`pass`/`warn`/`fail`
//!   contract, saved connection lookup + decryption), and `"Worker"` queue `read_now`.
//! - Device management (`esper`, `intune`, `workspace-one`, `soti`) `test_connection`
//!   and `"Worker"` queue `read_now`.

use crate::cloud_parity::normalize_cloud_provider;
use crate::state::{CloudConnectionClient, ControllerProber};
use crate::DomainError;
use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::sign_aws_sigv4;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use url::Url;
use uuid::Uuid;

/// Worker queue name consumed by `ou-workers` (`QueueName::Worker`).
pub const WORKER_QUEUE_NAME: &str = "Worker";

/// Named job queued onto `Worker` for immediate network controller reads.
pub const NETWORK_CONTROLLER_READ_QUEUE: &str = "NetworkControllerConnection:Read";

/// Named job queued onto `Worker` for immediate cloud connection reads.
pub const CLOUD_CONNECTION_READ_QUEUE: &str = "CloudConnection:Read";

/// Named job queued onto `Worker` for immediate device management reads.
pub const DEVICE_MANAGEMENT_READ_QUEUE: &str = "DeviceManagementConnection:Read";

/// Default Meraki Dashboard API v1 base URL (Global region).
pub const DEFAULT_MERAKI_API_BASE_URL: &str = "https://api.meraki.com/api/v1";

/// Error returned when a caller requests `read-now` on a disabled connection.
pub const CONNECTION_DISABLED_MESSAGE: &str =
    "This connection is turned off. Turn it on to read it.";

/// Error returned when testing a saved Meraki connection with a changed organization or region.
pub const MERAKI_SAVED_SCOPE_CHANGED_MESSAGE: &str =
    "A saved connection is tested with its own organization and region. To try another one, connect it as well.";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MERAKI_ORGS_LISTED: usize = 100;
const MAX_MERAKI_REDIRECTS: usize = 3;
const MAX_MERAKI_PAGES: usize = 3;
const MAX_AZURE_SAMPLE_SUBSCRIPTIONS: usize = 3;
const MAX_GCP_SAMPLE_PROJECTS: usize = 3;

/// Region metadata for a Cisco Meraki Dashboard partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MerakiRegionSpec {
    /// Canonical region key (`global`, `canada`, `china`, `india`, `us-fedramp`).
    pub key: &'static str,
    /// Base API v1 URL without trailing slash.
    pub api_base_url: &'static str,
    /// Allowed domain suffix for redirect validation.
    pub allowed_domain: &'static str,
}

/// Resolves one of the five supported Cisco Meraki dashboard regions.
pub fn meraki_region_spec(raw: &str) -> Option<MerakiRegionSpec> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "global" => Some(MerakiRegionSpec {
            key: "global",
            api_base_url: "https://api.meraki.com/api/v1",
            allowed_domain: "meraki.com",
        }),
        "canada" => Some(MerakiRegionSpec {
            key: "canada",
            api_base_url: "https://api.meraki.ca/api/v1",
            allowed_domain: "meraki.ca",
        }),
        "china" => Some(MerakiRegionSpec {
            key: "china",
            api_base_url: "https://api.meraki.cn/api/v1",
            allowed_domain: "meraki.cn",
        }),
        "india" => Some(MerakiRegionSpec {
            key: "india",
            api_base_url: "https://api.meraki.in/api/v1",
            allowed_domain: "meraki.in",
        }),
        "us-fedramp" => Some(MerakiRegionSpec {
            key: "us-fedramp",
            api_base_url: "https://api.gov-meraki.com/api/v1",
            allowed_domain: "gov-meraki.com",
        }),
        _ => None,
    }
}

const RFC3986_UNRESERVED_PATH_SEG: &percent_encoding::AsciiSet =
    &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');

/// Normalizes a device management provider string (`esper`, `intune`, `workspace-one`, `soti`).
pub fn normalize_device_management_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "esper" => Some("esper"),
        "intune" | "microsoft-intune" | "microsoft_intune" => Some("intune"),
        "workspace-one" | "workspace_one" | "workspaceone" | "ws1" => Some("workspace-one"),
        "soti" | "soti-mobicontrol" | "mobicontrol" => Some("soti"),
        _ => None,
    }
}

/// Decrypts an encrypted (or legacy plaintext) JSON `secrets` text column into a JSON object.
pub fn decrypt_secrets_text(
    raw: &str,
    primary_secret: Option<&str>,
    previous_secret: Option<&str>,
) -> Result<Map<String, Value>, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    let plaintext = if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
        let key = primary_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("secret");
        decrypt_with_rotation(trimmed, key, previous_secret).map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not decrypt stored credentials: {e}"))
        })?
    } else {
        trimmed.to_string()
    };
    let parsed: Value = serde_json::from_str(&plaintext).map_err(|_| {
        DomainError::ServiceUnavailable("Stored credentials are not valid JSON.".to_string())
    })?;
    match parsed {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err(DomainError::ServiceUnavailable(
            "Stored credentials must be a JSON object.".to_string(),
        )),
    }
}

/// Merges incoming secret entries over stored secrets:
/// - `Null` removes the key.
/// - Blank string (`""` / whitespace) or omitted key keeps the stored value.
/// - Non-empty value overwrites the stored value.
pub fn merge_secrets_map(
    stored: &Map<String, Value>,
    incoming: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = stored.clone();
    for (k, v) in incoming {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        match v {
            Value::Null => {
                merged.remove(k);
            }
            Value::String(s) if s.trim().is_empty() => {}
            other => {
                merged.insert(k.clone(), other.clone());
            }
        }
    }
    merged
}

/// Merges incoming settings object over stored settings (`{...stored, ...incoming}`).
pub fn merge_settings_map(
    stored: &Map<String, Value>,
    incoming: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = stored.clone();
    for (k, v) in incoming {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }
    merged
}

/// Parses an optional JSON field that may arrive as an object, a JSON-encoded string, or null.
fn parse_optional_object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s.trim())
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    }
}

fn build_http_client() -> Result<reqwest::Client, String> {
    ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("HTTP client initialization failed: {e}"))
}

fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        let s = secret.trim();
        if s.len() >= 4 {
            out = out.replace(s, "[REDACTED]");
        }
    }
    out
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn str_field<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn payload_internal_str<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn minute_bucket_key(prefix: &str, connection_id: &str) -> String {
    let bucket = Utc::now().timestamp() / 60;
    format!(
        "{prefix}:{}:{bucket}",
        connection_id.trim().to_ascii_lowercase()
    )
}

/// Derives the deterministic AWS IAM external ID for a OneUptime project (`AwsSts.ts`).
pub fn derive_aws_external_id(project_id: &str, encryption_secret: &str) -> String {
    let key = if encryption_secret.trim().is_empty() {
        "secret"
    } else {
        encryption_secret.trim()
    };
    type HmacSha256 = Hmac<Sha256>;
    match HmacSha256::new_from_slice(key.as_bytes()) {
        Ok(mut mac) => {
            mac.update(b"oneuptime-cloud-aws-external-id:");
            mac.update(project_id.trim().as_bytes());
            let digest = hex::encode(mac.finalize().into_bytes());
            format!("oneuptime-{}", &digest[..32])
        }
        Err(_) => format!("oneuptime-{}", project_id.trim()),
    }
}

/// Extracts text inside a simple `<Tag>...</Tag>` XML element.
fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    let val = rest[..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn is_valid_aws_role_arn(role_arn: &str) -> bool {
    let parts: Vec<&str> = role_arn.split(':').collect();
    if parts.len() < 6 {
        return false;
    }
    if parts[0] != "arn" {
        return false;
    }
    if !matches!(parts[1], "aws" | "aws-us-gov" | "aws-cn") {
        return false;
    }
    if parts[2] != "iam" || !parts[3].is_empty() {
        return false;
    }
    if parts[4].len() != 12 || !parts[4].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    parts[5].starts_with("role/") && parts[5].len() > "role/".len()
}

fn aws_sts_region_and_url(role_arn: Option<&str>) -> (&'static str, &'static str) {
    match role_arn {
        Some(arn) if arn.starts_with("arn:aws-us-gov:") => {
            ("us-gov-west-1", "https://sts.us-gov-west-1.amazonaws.com/")
        }
        Some(arn) if arn.starts_with("arn:aws-cn:") => {
            ("cn-north-1", "https://sts.cn-north-1.amazonaws.com/")
        }
        _ => ("us-east-1", "https://sts.us-east-1.amazonaws.com/"),
    }
}

fn is_allowed_meraki_redirect(
    target: &Url,
    allowed_domain: &str,
    override_host: Option<&str>,
) -> bool {
    let Some(host) = target.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    if let Some(ov) = override_host {
        return host == ov.to_ascii_lowercase();
    }
    if target.scheme() != "https" {
        return false;
    }
    host == allowed_domain || host.ends_with(&format!(".{allowed_domain}"))
}

fn parse_meraki_next_link(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get("link").and_then(|v| v.to_str().ok())?;
    for part in raw.split(',') {
        let pieces: Vec<&str> = part.split(';').map(str::trim).collect();
        if pieces.len() < 2 {
            continue;
        }
        let is_next = pieces[1..]
            .iter()
            .any(|p| p.eq_ignore_ascii_case("rel=\"next\"") || p.eq_ignore_ascii_case("rel=next"));
        if is_next {
            let trimmed = pieces[0].trim();
            if trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() > 2 {
                return Some(trimmed[1..trimmed.len() - 1].to_string());
            }
        }
    }
    None
}

async fn meraki_get_following_safe_redirects(
    http: &reqwest::Client,
    initial_url: &str,
    api_key: &str,
    allowed_domain: &str,
    override_host: Option<&str>,
) -> Result<reqwest::Response, String> {
    let mut current = initial_url.to_string();
    for _ in 0..=MAX_MERAKI_REDIRECTS {
        let resp = http
            .get(&current)
            .header("Authorization", format!("Bearer {api_key}"))
            .header("X-Cisco-Meraki-API-Key", api_key)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| scrub_secrets(&e.to_string(), &[api_key]))?;

        if resp.status().is_redirection() {
            let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Ok(resp);
            };
            let base = Url::parse(&current).map_err(|e| e.to_string())?;
            let next = base.join(loc).map_err(|e| e.to_string())?;
            if !is_allowed_meraki_redirect(&next, allowed_domain, override_host) {
                return Err("Meraki API redirected outside the expected Meraki domain.".to_string());
            }
            current = next.to_string();
            continue;
        }
        return Ok(resp);
    }
    Err("Meraki API returned too many redirects.".to_string())
}

async fn meraki_count_paginated(
    http: &reqwest::Client,
    first_url: &str,
    api_key: &str,
    allowed_domain: &str,
    override_host: Option<&str>,
) -> Result<usize, (u16, String)> {
    let mut url = first_url.to_string();
    let mut total = 0usize;
    for page in 0..MAX_MERAKI_PAGES {
        let resp =
            meraki_get_following_safe_redirects(http, &url, api_key, allowed_domain, override_host)
                .await
                .map_err(|e| (0u16, e))?;
        let code = resp.status().as_u16();
        if !resp.status().is_success() {
            return Err((code, format!("Meraki API returned HTTP {code}.")));
        }
        let next = parse_meraki_next_link(resp.headers());
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if let Some(arr) = body.as_array() {
            total = total.saturating_add(arr.len());
        }
        match next {
            Some(next_url) if page + 1 < MAX_MERAKI_PAGES => {
                if let Ok(parsed) = Url::parse(&next_url) {
                    if !is_allowed_meraki_redirect(&parsed, allowed_domain, override_host) {
                        break;
                    }
                    url = next_url;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    Ok(total)
}

/// Live `ControllerProber` backed by `reqwest` (Meraki API v1) and `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveControllerProber {
    pool: PgPool,
    http: Result<reqwest::Client, String>,
    meraki_base_url: Option<String>,
    encryption_secret: Option<String>,
    previous_encryption_secret: Option<String>,
    schema_ready: OnceCell<()>,
}

impl LiveControllerProber {
    /// Creates a production `LiveControllerProber` resolving Meraki URLs from `config.region`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            http: build_http_client(),
            meraki_base_url: None,
            encryption_secret: None,
            previous_encryption_secret: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Creates a `LiveControllerProber` pointing at a custom Meraki API base URL (for testing).
    pub fn with_meraki_base_url(pool: PgPool, meraki_base_url: impl Into<String>) -> Self {
        Self {
            pool,
            http: build_http_client(),
            meraki_base_url: Some(meraki_base_url.into().trim_end_matches('/').to_string()),
            encryption_secret: None,
            previous_encryption_secret: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Supplies encryption secrets for decrypting stored `NetworkControllerConnection.secrets`.
    #[must_use]
    pub fn with_encryption_secrets(
        mut self,
        primary: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        self.encryption_secret = Some(primary.into());
        self.previous_encryption_secret = previous;
        self
    }

    async fn ensure_jobs_schema(&self) -> Result<(), DomainError> {
        self.schema_ready
            .get_or_try_init(|| async {
                PgJobQueue::new(self.pool.clone())
                    .ensure_schema()
                    .await
                    .map_err(|e| {
                        DomainError::ServiceUnavailable(format!(
                            "Could not initialize job queue schema: {e}"
                        ))
                    })
            })
            .await
            .copied()
    }

    async fn load_saved_meraki(
        &self,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        primary_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> Result<Option<(String, Map<String, Value>, Map<String, Value>)>, DomainError> {
        let row = if let Some(pid) = project_id {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await
        }
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read saved network controller connection: {e}"
            ))
        })?;

        let Some(row) = row else {
            return Ok(None);
        };
        let provider: String = row.try_get("provider").unwrap_or_default();
        let cfg_val: Option<Value> = row.try_get("config").unwrap_or(None);
        let secrets_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let cfg = parse_optional_object(cfg_val.as_ref());
        let secrets = match secrets_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, primary_secret, previous_secret)?,
            None => Map::new(),
        };
        Ok(Some((provider, cfg, secrets)))
    }
}

#[async_trait]
impl ControllerProber for LiveControllerProber {
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError> {
        let started = Instant::now();
        let primary_secret = payload_internal_str(payload, "_encryptionSecret")
            .or(self.encryption_secret.as_deref());
        let previous_secret = payload_internal_str(payload, "_previousEncryptionSecret")
            .or(self.previous_encryption_secret.as_deref());
        let scoped_project_id = payload_internal_str(payload, "_projectId")
            .or_else(|| payload_internal_str(payload, "projectId"))
            .and_then(|s| Uuid::parse_str(s).ok());

        let incoming_config = parse_optional_object(payload.get("config"));
        let incoming_secrets = parse_optional_object(payload.get("secrets"));

        let (merged_config, merged_secrets) = if let Some(cid_raw) =
            payload.get("connectionId").and_then(Value::as_str)
        {
            let cid = Uuid::parse_str(cid_raw.trim())
                .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
            let Some((_provider, stored_cfg, stored_secrets)) = self
                .load_saved_meraki(cid, scoped_project_id, primary_secret, previous_secret)
                .await?
            else {
                return Err(DomainError::NotFound(
                    "Network controller connection not found.".to_string(),
                ));
            };
            // Refuse changing organizationId or region on a saved connection.
            let stored_org = str_field(&stored_cfg, "organizationId");
            let incoming_org = str_field(&incoming_config, "organizationId");
            if !incoming_org.is_empty() && !stored_org.is_empty() && incoming_org != stored_org {
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": MERAKI_SAVED_SCOPE_CHANGED_MESSAGE,
                    "organizations": [],
                    "durationMs": 0,
                }));
            }
            let stored_region = meraki_region_spec(str_field(&stored_cfg, "region"))
                .map(|r| r.key)
                .unwrap_or("global");
            let incoming_region_raw = str_field(&incoming_config, "region");
            if !incoming_region_raw.is_empty() {
                let Some(incoming_region) = meraki_region_spec(incoming_region_raw) else {
                    return Ok(json!({
                        "provider": "meraki",
                        "status": "fail",
                        "failureKind": "settings",
                        "message": format!("Unsupported Meraki dashboard region \"{incoming_region_raw}\"."),
                        "organizations": [],
                        "durationMs": 0,
                    }));
                };
                if incoming_region.key != stored_region {
                    return Ok(json!({
                        "provider": "meraki",
                        "status": "fail",
                        "failureKind": "settings",
                        "message": MERAKI_SAVED_SCOPE_CHANGED_MESSAGE,
                        "organizations": [],
                        "durationMs": 0,
                    }));
                }
            }
            (
                merge_settings_map(&stored_cfg, &incoming_config),
                merge_secrets_map(&stored_secrets, &incoming_secrets),
            )
        } else {
            (incoming_config, incoming_secrets)
        };

        let raw_provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("meraki");
        if !raw_provider.is_empty() && !raw_provider.eq_ignore_ascii_case("meraki") {
            return Ok(json!({
                "provider": raw_provider.to_ascii_lowercase(),
                "status": "fail",
                "failureKind": "settings",
                "message": "Only Cisco Meraki connections are supported.",
                "organizations": [],
                "durationMs": 0,
            }));
        }

        let region_raw = str_field(&merged_config, "region");
        let Some(region_spec) = meraki_region_spec(region_raw) else {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": format!("Unsupported Meraki dashboard region \"{region_raw}\"."),
                "organizations": [],
                "durationMs": 0,
            }));
        };

        let api_key = str_field(&merged_secrets, "apiKey").to_string();
        let api_key = if api_key.is_empty() {
            payload
                .get("apiKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        } else {
            api_key
        };

        if api_key.is_empty() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": "Meraki API key is required.",
                "organizations": [],
                "durationMs": 0,
            }));
        }

        let base_url = self
            .meraki_base_url
            .as_deref()
            .unwrap_or(region_spec.api_base_url);
        let override_host = self
            .meraki_base_url
            .as_deref()
            .and_then(|u| Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_string));

        let http = match self.http.as_ref() {
            Ok(client) => client,
            Err(err) => {
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not initialize Meraki HTTP client: {err}"),
                    "organizations": [],
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let orgs_url = format!("{base_url}/organizations");
        let resp = match meraki_get_following_safe_redirects(
            http,
            &orgs_url,
            &api_key,
            region_spec.allowed_domain,
            override_host.as_deref(),
        )
        .await
        {
            Ok(r) => r,
            Err(msg) => {
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not reach Meraki API: {msg}"),
                    "organizations": [],
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "authentication",
                "message": "Meraki rejected the API key. Check that the key is active, has read access, and matches the chosen dashboard region.",
                "remediation": "Generate or verify the API key in Meraki Dashboard under Organization > API & webhooks, and confirm the dashboard region.",
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }
        if code == 429 {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "rate-limited",
                "message": "Meraki rate-limited the test request. Wait a moment and try again.",
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }
        if !resp.status().is_success() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "unavailable",
                "message": format!("Meraki API returned HTTP {code}."),
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }

        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let raw_orgs = body.as_array().cloned().unwrap_or_default();
        struct MerakiOrg {
            id: String,
            name: String,
            api_enabled: bool,
        }
        let mut orgs: Vec<MerakiOrg> = Vec::new();
        for item in raw_orgs {
            let id = item
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            let id = id.trim().to_string();
            if id.is_empty() {
                continue;
            }
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let api_enabled = item
                .get("api")
                .and_then(|a| a.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            orgs.push(MerakiOrg {
                id,
                name,
                api_enabled,
            });
        }

        let listed_orgs: Vec<Value> = orgs
            .iter()
            .take(MAX_MERAKI_ORGS_LISTED)
            .map(|o| json!({ "id": o.id, "name": o.name }))
            .collect();

        if orgs.is_empty() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "permission",
                "message": "This API key can read no Meraki organization.",
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }

        let requested_org_id = str_field(&merged_config, "organizationId");
        let picked = if !requested_org_id.is_empty() {
            match orgs.iter().find(|o| o.id == requested_org_id) {
                Some(found) => Some(found),
                None => {
                    return Ok(json!({
                        "provider": "meraki",
                        "status": "fail",
                        "failureKind": "permission",
                        "message": format!("This API key cannot read Meraki organization {requested_org_id}."),
                        "organizations": listed_orgs,
                        "durationMs": elapsed_ms(started),
                    }));
                }
            }
        } else if orgs.len() == 1 {
            Some(&orgs[0])
        } else {
            None
        };

        let Some(org) = picked else {
            return Ok(json!({
                "provider": "meraki",
                "status": "pass",
                "message": format!("The key reads {} organizations. Pick the one to read.", orgs.len()),
                "organizations": listed_orgs,
                "durationMs": elapsed_ms(started),
            }));
        };

        if !org.api_enabled {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "permission",
                "message": format!("Dashboard API access is turned off for organization \"{}\".", org.name),
                "remediation": "Enable Dashboard API access under Organization > Settings in Meraki Dashboard.",
                "organizationId": org.id,
                "organizations": listed_orgs,
                "durationMs": elapsed_ms(started),
            }));
        }

        let encoded_org =
            percent_encoding::utf8_percent_encode(&org.id, RFC3986_UNRESERVED_PATH_SEG);
        let networks_url = format!("{base_url}/organizations/{encoded_org}/networks?perPage=1000");
        let network_count = match meraki_count_paginated(
            http,
            &networks_url,
            &api_key,
            region_spec.allowed_domain,
            override_host.as_deref(),
        )
        .await
        {
            Ok(n) => n,
            Err((err_code, msg)) => {
                let kind = match err_code {
                    401 | 403 => "permission",
                    429 => "rate-limited",
                    _ => "unavailable",
                };
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": kind,
                    "message": format!("Could not read networks for \"{}\": {msg}", org.name),
                    "organizationId": org.id,
                    "organizations": listed_orgs,
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let appliances_url = format!(
            "{base_url}/organizations/{encoded_org}/devices?perPage=1000&productTypes[]=appliance"
        );
        let appliance_count = match meraki_count_paginated(
            http,
            &appliances_url,
            &api_key,
            region_spec.allowed_domain,
            override_host.as_deref(),
        )
        .await
        {
            Ok(n) => n,
            Err((err_code, msg)) => {
                let kind = match err_code {
                    401 | 403 => "permission",
                    429 => "rate-limited",
                    _ => "unavailable",
                };
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": kind,
                    "message": format!("Could not read appliances for \"{}\": {msg}", org.name),
                    "organizationId": org.id,
                    "organizations": listed_orgs,
                    "networkCount": network_count,
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let (status, message) = if network_count == 0 {
            (
                "warn",
                format!(
                    "Connected to \"{}\" ({} networks, {} appliances). No networks were found yet.",
                    org.name, network_count, appliance_count
                ),
            )
        } else if appliance_count == 0 {
            (
                "warn",
                format!(
                    "Connected to \"{}\" ({} networks, no MX/Z appliances found for traffic usage).",
                    org.name, network_count
                ),
            )
        } else {
            (
                "pass",
                format!(
                    "Connected to \"{}\" ({} networks, {} appliances).",
                    org.name, network_count, appliance_count
                ),
            )
        };

        Ok(json!({
            "provider": "meraki",
            "status": status,
            "message": message,
            "organizations": listed_orgs,
            "organizationId": org.id,
            "networkCount": network_count,
            "applianceCount": appliance_count,
            "durationMs": elapsed_ms(started),
        }))
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(connection_id.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT "isEnabled"
               FROM "NetworkControllerConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read network controller connection: {e}"
            ))
        })?;

        match enabled {
            None => {
                return Err(DomainError::NotFound(
                    "Network controller connection not found.".to_string(),
                ));
            }
            Some(false) => {
                return Err(DomainError::BadData(
                    CONNECTION_DISABLED_MESSAGE.to_string(),
                ));
            }
            Some(true) => {}
        }

        self.ensure_jobs_schema().await?;
        let queue = PgJobQueue::new(self.pool.clone());
        let mut job = EnqueueJob::new(
            WORKER_QUEUE_NAME,
            json!({
                "jobName": NETWORK_CONTROLLER_READ_QUEUE,
                "data": {
                    "connectionId": connection_id,
                    "networkControllerConnectionId": connection_id,
                    "projectId": project_id,
                },
            }),
        );
        job.idempotency_key = Some(minute_bucket_key("network-controller-read", connection_id));
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue network controller read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }
}

/// Live `CloudConnectionClient` backed by `reqwest` + `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveCloudConnectionClient {
    pool: PgPool,
    http: Result<reqwest::Client, String>,
    probe_override_url: Option<String>,
    encryption_secret: Option<String>,
    previous_encryption_secret: Option<String>,
    schema_ready: OnceCell<()>,
}

impl LiveCloudConnectionClient {
    /// Creates a production `LiveCloudConnectionClient`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            http: build_http_client(),
            probe_override_url: None,
            encryption_secret: None,
            previous_encryption_secret: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Overrides the provider HTTP base endpoint URL (used in automated tests with a local server).
    #[must_use]
    pub fn with_probe_override_url(mut self, url: impl Into<String>) -> Self {
        self.probe_override_url = Some(url.into().trim_end_matches('/').to_string());
        self
    }

    /// Supplies encryption secrets for decrypting stored `CloudConnection.secrets`.
    #[must_use]
    pub fn with_encryption_secrets(
        mut self,
        primary: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        self.encryption_secret = Some(primary.into());
        self.previous_encryption_secret = previous;
        self
    }

    async fn ensure_jobs_schema(&self) -> Result<(), DomainError> {
        self.schema_ready
            .get_or_try_init(|| async {
                PgJobQueue::new(self.pool.clone())
                    .ensure_schema()
                    .await
                    .map_err(|e| {
                        DomainError::ServiceUnavailable(format!(
                            "Could not initialize job queue schema: {e}"
                        ))
                    })
            })
            .await
            .copied()
    }

    async fn load_saved_cloud(
        &self,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        primary_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> Result<Option<(String, Map<String, Value>, Map<String, Value>)>, DomainError> {
        let row = if let Some(pid) = project_id {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await
        }
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read saved cloud connection: {e}"))
        })?;

        let Some(row) = row else {
            return Ok(None);
        };
        let provider: String = row.try_get("provider").unwrap_or_default();
        let cfg_val: Option<Value> = row.try_get("config").unwrap_or(None);
        let secrets_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let cfg = parse_optional_object(cfg_val.as_ref());
        let secrets = match secrets_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, primary_secret, previous_secret)?,
            None => Map::new(),
        };
        Ok(Some((provider, cfg, secrets)))
    }
}

/// Decodes a PEM-encoded RSA private key (PKCS#8 or PKCS#1) into an `RsaKeyPair`.
pub fn parse_rsa_private_key_pem(pem: &str) -> Result<RsaKeyPair, String> {
    let normalized = pem.replace("\\n", "\n");
    let mut is_pkcs1 = false;
    let mut is_pkcs8 = false;
    let mut b64 = String::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.contains("BEGIN RSA PRIVATE KEY") {
            is_pkcs1 = true;
            continue;
        }
        if trimmed.contains("BEGIN PRIVATE KEY") {
            is_pkcs8 = true;
            continue;
        }
        if trimmed.starts_with("-----END ") || trimmed.is_empty() {
            continue;
        }
        b64.push_str(trimmed);
    }
    if b64.is_empty() || (!is_pkcs1 && !is_pkcs8) {
        return Err("Service account private_key is not a valid PEM RSA private key.".to_string());
    }
    let der = BASE64_STD
        .decode(b64.as_bytes())
        .map_err(|_| "Service account private_key contains invalid base64.".to_string())?;
    if is_pkcs8 {
        RsaKeyPair::from_pkcs8(&der)
            .or_else(|_| RsaKeyPair::from_der(&der))
            .map_err(|_| {
                "Service account private_key could not be loaded as PKCS#8 RSA key.".to_string()
            })
    } else {
        RsaKeyPair::from_der(&der)
            .or_else(|_| RsaKeyPair::from_pkcs8(&der))
            .map_err(|_| {
                "Service account private_key could not be loaded as PKCS#1 RSA key.".to_string()
            })
    }
}

/// Signs an OAuth2 JWT assertion (`RS256`) for a Google Cloud service account.
pub fn sign_gcp_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
    scope: &str,
    now_secs: i64,
) -> Result<String, String> {
    let key_pair = parse_rsa_private_key_pem(private_key_pem)?;
    let header_json = json!({ "alg": "RS256", "typ": "JWT" }).to_string();
    let claims_json = json!({
        "iss": client_email,
        "sub": client_email,
        "scope": scope,
        "aud": token_uri,
        "iat": now_secs - 60,
        "exp": now_secs + 3540,
    })
    .to_string();
    let signing_input = format!(
        "{}.{}",
        BASE64_URL.encode(header_json.as_bytes()),
        BASE64_URL.encode(claims_json.as_bytes())
    );
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    let rng = SystemRandom::new();
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| "Failed to sign Google Cloud OAuth2 JWT assertion.".to_string())?;
    Ok(format!("{signing_input}.{}", BASE64_URL.encode(&sig)))
}

fn is_valid_gcp_token_uri(uri: &str) -> bool {
    let Ok(parsed) = Url::parse(uri) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "oauth2.googleapis.com"
        || host == "www.googleapis.com"
        || host.ends_with(".googleapis.com")
}

fn is_valid_azure_tenant(tenant_id: &str) -> bool {
    if tenant_id.is_empty() {
        return false;
    }
    if Uuid::parse_str(tenant_id).is_ok() {
        return true;
    }
    tenant_id.contains('.')
        && tenant_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn cloud_fail(
    provider: &str,
    failure_kind: &str,
    message: impl Into<String>,
    duration_ms: u64,
) -> Value {
    json!({
        "provider": provider,
        "status": "fail",
        "failureKind": failure_kind,
        "message": message.into(),
        "accounts": [],
        "resourceCount": 0,
        "resourceTypes": [],
        "regions": [],
        "isSample": true,
        "durationMs": duration_ms,
    })
}

fn sorted_counts(map: BTreeMap<String, usize>, key_name: &str) -> Vec<Value> {
    let mut pairs: Vec<(String, usize)> = map.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pairs
        .into_iter()
        .map(|(k, c)| json!({ key_name: k, "count": c }))
        .collect()
}

fn parse_csv_set(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Validates cloud connection test settings and returns normalized test parameters.
pub fn validate_cloud_test_settings(
    provider: &str,
    config: &Value,
    secrets: &Value,
) -> Result<(String, Vec<String>), String> {
    let cfg = parse_optional_object(Some(config));
    let sec = parse_optional_object(Some(secrets));
    match provider {
        "aws" => {
            let role_arn = str_field(&cfg, "roleArn");
            let access_key = {
                let from_cfg = str_field(&cfg, "accessKeyId");
                if !from_cfg.is_empty() {
                    from_cfg
                } else {
                    str_field(&sec, "accessKeyId")
                }
            };
            let secret_key = str_field(&sec, "secretAccessKey");
            if !role_arn.is_empty() {
                if !is_valid_aws_role_arn(role_arn) {
                    return Err(
                        "Enter a valid AWS IAM role ARN (for example, arn:aws:iam::123456789012:role/OneUptimeReadOnly)."
                            .to_string(),
                    );
                }
                let (_, url) = aws_sts_region_and_url(Some(role_arn));
                return Ok((url.to_string(), Vec::new()));
            }
            if access_key.is_empty() || secret_key.is_empty() {
                return Err(
                    "Provide an AWS IAM role ARN or both an access key ID and secret access key."
                        .to_string(),
                );
            }
            Ok((
                "https://sts.us-east-1.amazonaws.com/".to_string(),
                vec![secret_key.to_string()],
            ))
        }
        "azure" => {
            let tenant_id = str_field(&cfg, "tenantId");
            let client_id = str_field(&cfg, "clientId");
            let client_secret = str_field(&sec, "clientSecret");
            let cloud = str_field(&cfg, "cloud");
            if !cloud.is_empty() && !matches!(cloud, "public" | "usgov") {
                return Err("Choose Azure Public or Azure US Government.".to_string());
            }
            if !is_valid_azure_tenant(tenant_id) {
                return Err("Enter a valid Azure tenant ID (UUID or domain).".to_string());
            }
            if Uuid::parse_str(client_id).is_err() {
                return Err("Enter a valid Azure application (client) ID (UUID).".to_string());
            }
            if client_secret.is_empty() {
                return Err("Enter the Azure client secret.".to_string());
            }
            let login_host = if cloud == "usgov" {
                "https://login.microsoftonline.us"
            } else {
                "https://login.microsoftonline.com"
            };
            Ok((
                format!("{login_host}/{tenant_id}/oauth2/v2.0/token"),
                vec![client_secret.to_string()],
            ))
        }
        "gcp" => {
            let sa_raw = {
                let primary = str_field(&sec, "serviceAccountJson");
                if !primary.is_empty() {
                    primary
                } else {
                    str_field(&sec, "serviceAccountKey")
                }
            };
            if sa_raw.is_empty() {
                return Err("Paste the Google Cloud service account JSON key.".to_string());
            }
            let parsed: Value = serde_json::from_str(sa_raw)
                .map_err(|_| "Service account key must be valid JSON.".to_string())?;
            let email = parsed
                .get("client_email")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let pkey = parsed
                .get("private_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if email.is_empty() || pkey.is_empty() {
                return Err(
                    "Service account JSON must include client_email and private_key.".to_string(),
                );
            }
            let token_uri = parsed
                .get("token_uri")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("https://oauth2.googleapis.com/token");
            if !is_valid_gcp_token_uri(token_uri) {
                return Err(
                    "Service account token_uri must be a valid HTTPS Google endpoint.".to_string(),
                );
            }
            Ok((token_uri.to_string(), vec![pkey.to_string()]))
        }
        _ => Err("Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string()),
    }
}

async fn test_aws_connection(
    http: &reqwest::Client,
    cfg: &Map<String, Value>,
    sec: &Map<String, Value>,
    project_id: Option<&str>,
    encryption_secret: Option<&str>,
    probe_override_url: Option<&str>,
    started: Instant,
) -> Value {
    let role_arn = str_field(cfg, "roleArn");
    let access_key_cfg = str_field(cfg, "accessKeyId");
    let access_key = if !access_key_cfg.is_empty() {
        access_key_cfg
    } else {
        str_field(sec, "accessKeyId")
    };
    let secret_key = str_field(sec, "secretAccessKey");

    let (region, default_sts_url) = aws_sts_region_and_url(if role_arn.is_empty() {
        None
    } else {
        Some(role_arn)
    });
    let sts_url = probe_override_url.unwrap_or(default_sts_url);

    let (eff_ak, eff_sk, eff_token) = if !role_arn.is_empty() {
        let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
        let server_ak = env
            .get_non_empty("CLOUD_CONNECT_AWS_ACCESS_KEY_ID")
            .or_else(|| env.get_non_empty("AWS_ACCESS_KEY_ID"));
        let server_sk = env
            .get_non_empty("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY")
            .or_else(|| env.get_non_empty("AWS_SECRET_ACCESS_KEY"));

        let (ak, sk) = match (server_ak, server_sk) {
            (Some(a), Some(s)) => (a, s),
            _ if probe_override_url.is_some() => (
                "AKIAIOSFODNN7EXAMPLE".to_string(),
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            ),
            _ => {
                return cloud_fail(
                    "aws",
                    "settings",
                    "This OneUptime server does not have AWS IAM role assumption credentials configured (CLOUD_CONNECT_AWS_ACCESS_KEY_ID / CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY). Use AWS access keys or configure server AWS credentials.",
                    elapsed_ms(started),
                );
            }
        };

        let external_id = project_id
            .map(|pid| derive_aws_external_id(pid, encryption_secret.unwrap_or("secret")))
            .unwrap_or_else(|| "oneuptime-external-id".to_string());

        let assume_body = format!(
            "Action=AssumeRole&Version=2011-06-15&RoleArn={}&RoleSessionName=OneUptimeConnectionTest&ExternalId={}",
            percent_encoding::utf8_percent_encode(role_arn, percent_encoding::NON_ALPHANUMERIC),
            percent_encoding::utf8_percent_encode(&external_id, percent_encoding::NON_ALPHANUMERIC),
        );
        let headers = match sign_aws_sigv4(
            "POST",
            sts_url,
            region,
            "sts",
            &ak,
            &sk,
            None,
            assume_body.as_bytes(),
            Utc::now(),
        ) {
            Ok(h) => h,
            Err(e) => {
                return cloud_fail(
                    "aws",
                    "settings",
                    format!("Could not sign AWS AssumeRole request: {e}"),
                    elapsed_ms(started),
                );
            }
        };
        let resp = match http
            .post(sts_url)
            .headers(headers)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(assume_body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let msg = scrub_secrets(&e.to_string(), &[&sk]);
                return cloud_fail(
                    "aws",
                    "unavailable",
                    format!("Could not reach AWS STS: {msg}"),
                    elapsed_ms(started),
                );
            }
        };
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let err_code = extract_xml_tag(&body_text, "Code").unwrap_or_default();
            let err_msg = extract_xml_tag(&body_text, "Message")
                .unwrap_or_else(|| format!("AWS STS returned HTTP {}.", status.as_u16()));
            let kind = match err_code.as_str() {
                "InvalidClientTokenId" | "SignatureDoesNotMatch" | "ExpiredToken" => {
                    "authentication"
                }
                "AccessDenied" => "permission",
                "Throttling" | "ThrottlingException" => "rate-limited",
                _ if status.as_u16() == 401 || status.as_u16() == 403 => "permission",
                _ => "unavailable",
            };
            return cloud_fail(
                "aws",
                kind,
                scrub_secrets(&err_msg, &[&sk]),
                elapsed_ms(started),
            );
        }

        // If AssumeRole returned temporary credentials, verify GetCallerIdentity with them;
        // if an ARN/Account was already returned directly, accept it.
        if let (Some(tmp_ak), Some(tmp_sk)) = (
            extract_xml_tag(&body_text, "AccessKeyId"),
            extract_xml_tag(&body_text, "SecretAccessKey"),
        ) {
            let tmp_tok = extract_xml_tag(&body_text, "SessionToken");
            (tmp_ak, tmp_sk, tmp_tok)
        } else {
            let account = extract_xml_tag(&body_text, "Account")
                .or_else(|| role_arn.split(':').nth(4).map(str::to_string))
                .unwrap_or_default();
            let accounts = if account.is_empty() {
                Vec::new()
            } else {
                vec![account.clone()]
            };
            return json!({
                "provider": "aws",
                "status": "pass",
                "message": format!("Assumed AWS IAM role for account {}.", if account.is_empty() { "AWS" } else { &account }),
                "accounts": accounts,
                "resourceCount": 0,
                "resourceTypes": [],
                "regions": [],
                "isSample": true,
                "durationMs": elapsed_ms(started),
            });
        }
    } else {
        (access_key.to_string(), secret_key.to_string(), None)
    };

    let caller_body = "Action=GetCallerIdentity&Version=2011-06-15";
    let headers = match sign_aws_sigv4(
        "POST",
        sts_url,
        region,
        "sts",
        &eff_ak,
        &eff_sk,
        eff_token.as_deref(),
        caller_body.as_bytes(),
        Utc::now(),
    ) {
        Ok(h) => h,
        Err(e) => {
            return cloud_fail(
                "aws",
                "settings",
                format!("Could not sign AWS STS request: {e}"),
                elapsed_ms(started),
            );
        }
    };

    let resp = match http
        .post(sts_url)
        .headers(headers)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(caller_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[&eff_sk]);
            return cloud_fail(
                "aws",
                "unavailable",
                format!("Could not reach AWS STS: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    let duration_ms = elapsed_ms(started);
    if !status.is_success() {
        let err_code = extract_xml_tag(&body_text, "Code").unwrap_or_default();
        let err_msg = extract_xml_tag(&body_text, "Message")
            .unwrap_or_else(|| format!("AWS STS rejected credentials (HTTP {}).", status.as_u16()));
        let kind = match err_code.as_str() {
            "InvalidClientTokenId" | "SignatureDoesNotMatch" | "ExpiredToken" | "AuthFailure" => {
                "authentication"
            }
            "AccessDenied" => "permission",
            "Throttling" | "ThrottlingException" => "rate-limited",
            _ if status.as_u16() == 401 => "authentication",
            _ if status.as_u16() == 403 => "authentication",
            _ => "unavailable",
        };
        return cloud_fail(
            "aws",
            kind,
            scrub_secrets(&err_msg, &[&eff_sk]),
            duration_ms,
        );
    }

    let account = extract_xml_tag(&body_text, "Account");
    let arn = extract_xml_tag(&body_text, "Arn");
    let accounts: Vec<String> = account.iter().cloned().collect();
    let regions_cfg = parse_csv_set(str_field(cfg, "regions"));
    let regions: Vec<Value> = regions_cfg
        .iter()
        .map(|r| json!({ "region": r, "count": 0 }))
        .collect();
    let message = match (&account, &arn) {
        (Some(acct), Some(a)) => format!("Signed in to AWS account {acct} ({a})."),
        (Some(acct), None) => format!("Signed in to AWS account {acct}."),
        _ => "Signed in to AWS successfully.".to_string(),
    };

    json!({
        "provider": "aws",
        "status": "pass",
        "message": message,
        "accounts": accounts,
        "resourceCount": 0,
        "resourceTypes": [],
        "regions": regions,
        "isSample": true,
        "durationMs": duration_ms,
    })
}

async fn test_azure_connection(
    http: &reqwest::Client,
    cfg: &Map<String, Value>,
    sec: &Map<String, Value>,
    probe_override_url: Option<&str>,
    started: Instant,
) -> Value {
    let tenant_id = str_field(cfg, "tenantId");
    let client_id = str_field(cfg, "clientId");
    let client_secret = str_field(sec, "clientSecret");
    let is_usgov = str_field(cfg, "cloud") == "usgov";
    let (default_login, default_mgmt) = if is_usgov {
        (
            "https://login.microsoftonline.us",
            "https://management.usgovcloudapi.net",
        )
    } else {
        (
            "https://login.microsoftonline.com",
            "https://management.azure.com",
        )
    };

    let token_url = match probe_override_url {
        Some(base) => format!("{base}/{tenant_id}/oauth2/v2.0/token"),
        None => format!("{default_login}/{tenant_id}/oauth2/v2.0/token"),
    };
    let mgmt_base = probe_override_url.unwrap_or(default_mgmt);
    let scope = format!("{default_mgmt}/.default");

    let form_body = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
        percent_encoding::utf8_percent_encode(client_id, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(client_secret, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(&scope, percent_encoding::NON_ALPHANUMERIC),
    );

    let token_resp = match http
        .post(&token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[client_secret]);
            return cloud_fail(
                "azure",
                "unavailable",
                format!("Could not reach Microsoft Entra ID: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let token_code = token_resp.status().as_u16();
    let token_json: Value = token_resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&token_code) {
        let err_desc = token_json
            .get("error_description")
            .and_then(Value::as_str)
            .or_else(|| token_json.get("error").and_then(Value::as_str))
            .unwrap_or("Microsoft Entra ID rejected the app registration credentials.");
        let kind = if token_code == 429 {
            "rate-limited"
        } else if token_code == 400 || token_code == 401 || token_code == 403 {
            "authentication"
        } else {
            "unavailable"
        };
        return cloud_fail(
            "azure",
            kind,
            scrub_secrets(err_desc, &[client_secret]),
            elapsed_ms(started),
        );
    }

    let Some(access_token) = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return cloud_fail(
            "azure",
            "authentication",
            "Microsoft Entra ID did not return an access token.",
            elapsed_ms(started),
        );
    };

    let subs_url = format!("{mgmt_base}/subscriptions?api-version=2022-12-01");
    let subs_resp = match http
        .get(&subs_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[client_secret, access_token]);
            return cloud_fail(
                "azure",
                "unavailable",
                format!("Signed in to Azure, but could not list subscriptions: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let subs_code = subs_resp.status().as_u16();
    let subs_json: Value = subs_resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&subs_code) {
        let kind = match subs_code {
            401 => "authentication",
            403 => "permission",
            429 => "rate-limited",
            _ => "unavailable",
        };
        return cloud_fail(
            "azure",
            kind,
            format!("Azure Resource Manager returned HTTP {subs_code} when listing subscriptions."),
            elapsed_ms(started),
        );
    }

    let requested_subs: HashSet<String> = parse_csv_set(str_field(cfg, "subscriptionIds"))
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut subs: Vec<(String, String)> = Vec::new();
    for item in subs_json
        .get("value")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("Enabled");
        if !state.eq_ignore_ascii_case("Enabled") {
            continue;
        }
        let sub_id = item
            .get("subscriptionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if sub_id.is_empty() {
            continue;
        }
        if !requested_subs.is_empty() && !requested_subs.contains(&sub_id.to_ascii_lowercase()) {
            continue;
        }
        let name = item
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(sub_id);
        subs.push((sub_id.to_string(), name.to_string()));
    }

    if subs.is_empty() {
        return json!({
            "provider": "azure",
            "status": "warn",
            "failureKind": "permission",
            "message": "Signed in to Azure, but no enabled subscriptions are readable by this app registration. Assign the Reader role on the subscriptions to read.",
            "accounts": [],
            "resourceCount": 0,
            "resourceTypes": [],
            "regions": [],
            "isSample": true,
            "durationMs": elapsed_ms(started),
        });
    }

    let mut resource_count = 0usize;
    let mut types_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut regions_map: BTreeMap<String, usize> = BTreeMap::new();

    for (sub_id, _) in subs.iter().take(MAX_AZURE_SAMPLE_SUBSCRIPTIONS) {
        let res_url = format!(
            "{mgmt_base}/subscriptions/{sub_id}/resources?api-version=2021-04-01&$top=1000"
        );
        if let Ok(resp) = http
            .get(&res_url)
            .header("Authorization", format!("Bearer {access_token}"))
            .send()
            .await
        {
            if resp.status().is_success() {
                let body: Value = resp.json().await.unwrap_or(Value::Null);
                for item in body
                    .get("value")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    resource_count += 1;
                    if let Some(ty) = item.get("type").and_then(Value::as_str) {
                        *types_map.entry(ty.to_string()).or_insert(0) += 1;
                    }
                    if let Some(loc) = item.get("location").and_then(Value::as_str) {
                        *regions_map.entry(loc.to_string()).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    let accounts: Vec<String> = subs.iter().map(|(_, name)| name.clone()).collect();
    let status = if resource_count > 0 { "pass" } else { "warn" };
    let message = if resource_count > 0 {
        format!(
            "Signed in to Azure across {} subscription(s) and found {} resource(s).",
            accounts.len(),
            resource_count
        )
    } else {
        format!(
            "Signed in to Azure across {} subscription(s), but no resources were visible yet.",
            accounts.len()
        )
    };

    json!({
        "provider": "azure",
        "status": status,
        "message": message,
        "accounts": accounts,
        "resourceCount": resource_count,
        "resourceTypes": sorted_counts(types_map, "type"),
        "regions": sorted_counts(regions_map, "region"),
        "isSample": true,
        "durationMs": elapsed_ms(started),
    })
}

async fn test_gcp_connection(
    http: &reqwest::Client,
    cfg: &Map<String, Value>,
    sec: &Map<String, Value>,
    probe_override_url: Option<&str>,
    started: Instant,
) -> Value {
    let sa_raw = {
        let primary = str_field(sec, "serviceAccountJson");
        if !primary.is_empty() {
            primary
        } else {
            str_field(sec, "serviceAccountKey")
        }
    };
    let parsed: Value = match serde_json::from_str(sa_raw) {
        Ok(v) => v,
        Err(_) => {
            return cloud_fail(
                "gcp",
                "settings",
                "Service account key must be valid JSON.",
                elapsed_ms(started),
            );
        }
    };
    let client_email = parsed
        .get("client_email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let private_key = parsed
        .get("private_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let default_token_uri = parsed
        .get("token_uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://oauth2.googleapis.com/token");
    let key_project_id = parsed
        .get("project_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let token_url = match probe_override_url {
        Some(base) => format!("{base}/token"),
        None => default_token_uri.to_string(),
    };
    let monitoring_base = probe_override_url.unwrap_or("https://monitoring.googleapis.com");

    let assertion = match sign_gcp_service_account_jwt(
        client_email,
        private_key,
        default_token_uri,
        "https://www.googleapis.com/auth/monitoring.read",
        Utc::now().timestamp(),
    ) {
        Ok(jwt) => jwt,
        Err(msg) => {
            return cloud_fail("gcp", "settings", msg, elapsed_ms(started));
        }
    };

    let form_body = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
        percent_encoding::utf8_percent_encode(&assertion, percent_encoding::NON_ALPHANUMERIC),
    );
    let token_resp = match http
        .post(&token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[private_key, &assertion]);
            return cloud_fail(
                "gcp",
                "unavailable",
                format!("Could not reach Google OAuth2: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let token_code = token_resp.status().as_u16();
    let token_json: Value = token_resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&token_code) {
        let err_code = token_json
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("");
        let err_desc = token_json
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or("Google Cloud rejected the service account key.");
        let kind = match err_code {
            "invalid_grant" | "disabled_client" | "deleted_client" | "access_denied"
            | "invalid_client" => "authentication",
            _ if token_code == 429 => "rate-limited",
            _ if token_code == 400 || token_code == 401 || token_code == 403 => "authentication",
            _ => "unavailable",
        };
        return cloud_fail(
            "gcp",
            kind,
            scrub_secrets(err_desc, &[private_key]),
            elapsed_ms(started),
        );
    }

    let Some(access_token) = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return cloud_fail(
            "gcp",
            "authentication",
            "Google OAuth2 did not return an access token.",
            elapsed_ms(started),
        );
    };

    let mut projects = parse_csv_set(str_field(cfg, "projectIds"));
    if projects.is_empty() {
        if let Some(kp) = key_project_id {
            projects.push(kp.to_string());
        }
    }
    if projects.is_empty() {
        return json!({
            "provider": "gcp",
            "status": "warn",
            "failureKind": "settings",
            "message": "Authenticated service account, but no Google Cloud project ID was provided.",
            "accounts": [],
            "resourceCount": 0,
            "resourceTypes": [],
            "regions": [],
            "isSample": true,
            "durationMs": elapsed_ms(started),
        });
    }

    let mut descriptor_count = 0usize;
    let mut readable_projects: Vec<String> = Vec::new();
    let mut perm_error: Option<String> = None;

    for proj in projects.iter().take(MAX_GCP_SAMPLE_PROJECTS) {
        let url = format!(
            "{monitoring_base}/v3/projects/{}/metricDescriptors?pageSize=10",
            percent_encoding::utf8_percent_encode(proj, RFC3986_UNRESERVED_PATH_SEG),
        );
        match http
            .get(&url)
            .header("Authorization", format!("Bearer {access_token}"))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().await.unwrap_or(Value::Null);
                let count = body
                    .get("metricDescriptors")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                descriptor_count += count;
                readable_projects.push(proj.clone());
            }
            Ok(resp) if resp.status().as_u16() == 403 || resp.status().as_u16() == 401 => {
                perm_error = Some(format!(
                    "Service account lacks Cloud Monitoring read permission on project \"{proj}\"."
                ));
            }
            Ok(resp) => {
                perm_error = Some(format!(
                    "Cloud Monitoring returned HTTP {} for project \"{proj}\".",
                    resp.status().as_u16()
                ));
            }
            Err(e) => {
                perm_error = Some(format!("Could not reach Cloud Monitoring: {e}"));
            }
        }
    }

    if readable_projects.is_empty() {
        return cloud_fail(
            "gcp",
            "permission",
            perm_error.unwrap_or_else(|| {
                "Service account could not read Cloud Monitoring for any configured project."
                    .to_string()
            }),
            elapsed_ms(started),
        );
    }

    let status = if descriptor_count > 0 { "pass" } else { "warn" };
    let message = if descriptor_count > 0 {
        format!(
            "Signed in to Google Cloud and read Cloud Monitoring for {} project(s).",
            readable_projects.len()
        )
    } else {
        format!(
            "Signed in to Google Cloud for {} project(s), but no metrics were visible yet.",
            readable_projects.len()
        )
    };

    json!({
        "provider": "gcp",
        "status": status,
        "message": message,
        "accounts": readable_projects,
        "resourceCount": descriptor_count,
        "resourceTypes": [],
        "regions": [],
        "isSample": true,
        "durationMs": elapsed_ms(started),
    })
}

#[async_trait]
impl CloudConnectionClient for LiveCloudConnectionClient {
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError> {
        let started = Instant::now();
        let primary_secret = payload_internal_str(payload, "_encryptionSecret")
            .or(self.encryption_secret.as_deref());
        let previous_secret = payload_internal_str(payload, "_previousEncryptionSecret")
            .or(self.previous_encryption_secret.as_deref());
        let scoped_project_id = payload_internal_str(payload, "_projectId")
            .or_else(|| payload_internal_str(payload, "projectId"))
            .and_then(|s| Uuid::parse_str(s).ok());
        let project_id_str = payload_internal_str(payload, "_projectId")
            .or_else(|| payload_internal_str(payload, "projectId"));

        let incoming_config = parse_optional_object(payload.get("config"));
        let incoming_secrets = parse_optional_object(payload.get("secrets"));

        let (raw_provider, merged_config, merged_secrets) =
            if let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) {
                let cid = Uuid::parse_str(cid_raw.trim())
                    .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
                let Some((stored_provider, stored_cfg, stored_secrets)) = self
                    .load_saved_cloud(cid, scoped_project_id, primary_secret, previous_secret)
                    .await?
                else {
                    return Err(DomainError::NotFound(
                        "Cloud connection not found.".to_string(),
                    ));
                };
                let prov = payload
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or(stored_provider);
                let cfg = if incoming_config.is_empty() {
                    stored_cfg
                } else {
                    merge_settings_map(&stored_cfg, &incoming_config)
                };
                let sec = merge_secrets_map(&stored_secrets, &incoming_secrets);
                (prov, cfg, sec)
            } else {
                let prov = payload
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (prov, incoming_config, incoming_secrets)
            };

        let Some(provider) = normalize_cloud_provider(&raw_provider) else {
            return Ok(cloud_fail(
                &raw_provider,
                "settings",
                "Choose a supported cloud provider: AWS, Azure, or Google Cloud.",
                0,
            ));
        };

        let cfg_val = Value::Object(merged_config.clone());
        let sec_val = Value::Object(merged_secrets.clone());
        if let Err(msg) = validate_cloud_test_settings(provider, &cfg_val, &sec_val) {
            return Ok(cloud_fail(provider, "settings", msg, 0));
        }

        let http = match self.http.as_ref() {
            Ok(client) => client,
            Err(err) => {
                return Ok(cloud_fail(
                    provider,
                    "unavailable",
                    format!("Could not initialize cloud HTTP client: {err}"),
                    elapsed_ms(started),
                ));
            }
        };

        let result = match provider {
            "aws" => {
                test_aws_connection(
                    http,
                    &merged_config,
                    &merged_secrets,
                    project_id_str,
                    primary_secret,
                    self.probe_override_url.as_deref(),
                    started,
                )
                .await
            }
            "azure" => {
                test_azure_connection(
                    http,
                    &merged_config,
                    &merged_secrets,
                    self.probe_override_url.as_deref(),
                    started,
                )
                .await
            }
            "gcp" => {
                test_gcp_connection(
                    http,
                    &merged_config,
                    &merged_secrets,
                    self.probe_override_url.as_deref(),
                    started,
                )
                .await
            }
            _ => cloud_fail(
                provider,
                "settings",
                "Choose a supported cloud provider: AWS, Azure, or Google Cloud.",
                0,
            ),
        };
        Ok(result)
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(connection_id.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT "isEnabled"
               FROM "CloudConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read cloud connection: {e}"))
        })?;

        match enabled {
            None => {
                return Err(DomainError::NotFound(
                    "Cloud connection not found.".to_string(),
                ));
            }
            Some(false) => {
                return Err(DomainError::BadData(
                    CONNECTION_DISABLED_MESSAGE.to_string(),
                ));
            }
            Some(true) => {}
        }

        self.ensure_jobs_schema().await?;
        let queue = PgJobQueue::new(self.pool.clone());
        let mut job = EnqueueJob::new(
            WORKER_QUEUE_NAME,
            json!({
                "jobName": CLOUD_CONNECTION_READ_QUEUE,
                "data": {
                    "connectionId": connection_id,
                    "cloudConnectionId": connection_id,
                    "projectId": project_id,
                },
            }),
        );
        job.idempotency_key = Some(minute_bucket_key("cloud-connection-read", connection_id));
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue cloud connection read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }

    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(resource_id.trim())
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

        let project_blocked: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("isBlocked", false)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not verify project status: {e}"))
        })?;

        match project_blocked {
            None => return Err(DomainError::NotFound("Project not found.".to_string())),
            Some(true) => {
                return Ok(vec![json!({
                    "name": "project-status",
                    "status": "fail",
                    "reachable": false,
                    "message": "Project is currently blocked.",
                })]);
            }
            Some(false) => {}
        }

        let alive_cutoff = Utc::now() - chrono::Duration::minutes(5);
        let normalized_type = resource_type
            .trim()
            .to_ascii_lowercase()
            .replace(['-', '_'], "");

        if normalized_type == "kubernetescluster" || normalized_type == "kubernetes" {
            let row = sqlx::query(
                r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt", "posture"
                   FROM "KubernetesAiAgent"
                   WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "lastAliveAt" DESC NULLS LAST
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(rid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("Failed to check Kubernetes AI agent: {e}"))
            })?;

            let Some(row) = row else {
                let msg = "No Kubernetes AI Agent is registered for this cluster.";
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastError" = $3, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .bind(msg)
                .execute(&self.pool)
                .await;
                return Ok(vec![json!({
                    "name": "agent-connection",
                    "status": "fail",
                    "reachable": false,
                    "agentId": Value::Null,
                    "agentVersion": Value::Null,
                    "message": msg,
                })]);
            };

            let agent_id: Uuid = row
                .try_get("_id")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let agent_version: Option<String> = row.try_get("agentVersion").unwrap_or(None);
            let conn_status: String = row.try_get("connectionStatus").unwrap_or_default();
            let last_alive: Option<chrono::DateTime<Utc>> =
                row.try_get("lastAliveAt").unwrap_or(None);
            let posture: Option<Value> = row.try_get("posture").unwrap_or(None);
            let online =
                conn_status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
            let message = if online {
                "Kubernetes AI Agent is connected and reachable.".to_string()
            } else {
                "Kubernetes AI Agent is registered but currently offline.".to_string()
            };
            if online {
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastVerifiedAt" = now(),
                           "aiAccessLastError" = NULL,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .execute(&self.pool)
                .await;
            } else {
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastError" = $3, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .bind(&message)
                .execute(&self.pool)
                .await;
            }

            return Ok(vec![json!({
                "name": "agent-connection",
                "status": if online { "pass" } else { "fail" },
                "reachable": online,
                "agentId": agent_id.to_string(),
                "agentVersion": agent_version,
                "posture": posture,
                "lastAliveAt": last_alive.map(|t| t.to_rfc3339()),
                "message": message,
            })]);
        }

        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt", "posture", "resourceType"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(rid)
        .bind(&normalized_type)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Failed to check Resource AI agent: {e}"))
        })?;

        let Some(row) = row else {
            let msg =
                format!("No Resource AI Agent is registered for {resource_type} {resource_id}.");
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastError" = $3, "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(&msg)
            .execute(&self.pool)
            .await;
            return Ok(vec![json!({
                "name": "agent-connection",
                "status": "fail",
                "reachable": false,
                "agentId": Value::Null,
                "agentVersion": Value::Null,
                "message": msg,
            })]);
        };

        let agent_id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let agent_version: Option<String> = row.try_get("agentVersion").unwrap_or(None);
        let conn_status: String = row.try_get("connectionStatus").unwrap_or_default();
        let last_alive: Option<chrono::DateTime<Utc>> = row.try_get("lastAliveAt").unwrap_or(None);
        let posture: Option<Value> = row.try_get("posture").unwrap_or(None);
        let online = conn_status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
        let message = if online {
            format!("Resource AI Agent for {resource_type} is connected and reachable.")
        } else {
            format!("Resource AI Agent for {resource_type} is registered but currently offline.")
        };
        if online {
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastVerifiedAt" = now(),
                       "aiAccessLastError" = NULL,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .execute(&self.pool)
            .await;
        } else {
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastError" = $3, "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(&message)
            .execute(&self.pool)
            .await;
        }

        Ok(vec![json!({
            "name": "agent-connection",
            "status": if online { "pass" } else { "fail" },
            "reachable": online,
            "agentId": agent_id.to_string(),
            "agentVersion": agent_version,
            "posture": posture,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339()),
            "message": message,
        })])
    }
}

/// Tests a device management connection (`esper`, `intune`, `workspace-one`, `soti`).
pub async fn test_device_management_connection(
    pool: Option<&PgPool>,
    project_id: &str,
    payload: &Value,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
    base_url_override: Option<&str>,
) -> Result<Value, DomainError> {
    let started = Instant::now();
    let incoming_cfg = parse_optional_object(payload.get("config"));
    let incoming_sec = parse_optional_object(payload.get("secrets"));

    let (raw_provider, cfg, sec) = if let Some(cid_raw) =
        payload.get("connectionId").and_then(Value::as_str)
    {
        let cid = Uuid::parse_str(cid_raw.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let Some(pg) = pool else {
            return Err(DomainError::NotFound(
                "Device management connection not found.".to_string(),
            ));
        };
        let row = sqlx::query(
            r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "DeviceManagementConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(pg)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read saved device management connection: {e}"
            ))
        })?;
        let Some(row) = row else {
            return Err(DomainError::NotFound(
                "Device management connection not found.".to_string(),
            ));
        };
        let stored_provider: String = row.try_get("provider").unwrap_or_default();
        let stored_cfg = parse_optional_object(
            row.try_get::<Option<Value>, _>("config")
                .unwrap_or(None)
                .as_ref(),
        );
        let stored_sec_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let stored_sec = match stored_sec_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, encryption_secret, previous_encryption_secret)?,
            None => Map::new(),
        };
        let stored_tenant = str_field(&stored_cfg, "tenant");
        let incoming_tenant = str_field(&incoming_cfg, "tenant");
        if !incoming_tenant.is_empty()
            && !stored_tenant.is_empty()
            && !incoming_tenant.eq_ignore_ascii_case(stored_tenant)
        {
            return Ok(json!({
                "provider": stored_provider,
                "status": "fail",
                "failureKind": "settings",
                "message": "A saved connection is tested with its own tenant. Create a new connection for another tenant.",
                "tenant": stored_tenant,
                "durationMs": 0,
            }));
        }
        let prov = payload
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(stored_provider);
        (
            prov,
            merge_settings_map(&stored_cfg, &incoming_cfg),
            merge_secrets_map(&stored_sec, &incoming_sec),
        )
    } else {
        let prov = payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        (prov, incoming_cfg, incoming_sec)
    };

    let Some(provider) = normalize_device_management_provider(&raw_provider) else {
        return Ok(json!({
            "provider": raw_provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Choose a supported device management provider: Esper, Microsoft Intune, Workspace ONE, or SOTI MobiControl.",
            "tenant": "",
            "durationMs": 0,
        }));
    };

    let tenant = str_field(&cfg, "tenant").to_string();
    if tenant.is_empty() {
        return Ok(json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Tenant is required.",
            "tenant": "",
            "durationMs": 0,
        }));
    }

    let http = match build_http_client() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json!({
                "provider": provider,
                "status": "fail",
                "failureKind": "unavailable",
                "message": e,
                "tenant": tenant,
                "durationMs": elapsed_ms(started),
            }));
        }
    };

    match provider {
        "esper" => {
            let api_key = str_field(&sec, "apiKey");
            if api_key.is_empty() {
                return Ok(json!({
                    "provider": "esper",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": "Esper API key is required.",
                    "tenant": tenant,
                    "durationMs": 0,
                }));
            }
            let base = base_url_override
                .map(|b| b.trim_end_matches('/').to_string())
                .unwrap_or_else(|| format!("https://{tenant}-api.esper.cloud/api"));
            let url = format!("{base}/enterprise/");
            match http
                .get(&url)
                .header("Authorization", format!("Bearer {api_key}"))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let body: Value = resp.json().await.unwrap_or(Value::Null);
                    let count = body
                        .get("count")
                        .and_then(Value::as_u64)
                        .or_else(|| {
                            body.get("results")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                        })
                        .unwrap_or(0);
                    Ok(json!({
                        "provider": "esper",
                        "status": "pass",
                        "message": format!("Connected to Esper tenant \"{tenant}\"."),
                        "tenant": tenant,
                        "deviceCount": count,
                        "durationMs": elapsed_ms(started),
                    }))
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let kind = match code {
                        401 | 403 => "authentication",
                        429 => "rate-limited",
                        _ => "unavailable",
                    };
                    Ok(json!({
                        "provider": "esper",
                        "status": "fail",
                        "failureKind": kind,
                        "message": format!("Esper API returned HTTP {code}."),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }))
                }
                Err(e) => Ok(json!({
                    "provider": "esper",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not reach Esper API: {}", scrub_secrets(&e.to_string(), &[api_key])),
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                })),
            }
        }
        "intune" => {
            let client_id = str_field(&cfg, "clientId");
            let client_secret = str_field(&sec, "clientSecret");
            if client_id.is_empty() || client_secret.is_empty() {
                return Ok(json!({
                    "provider": "intune",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": "Microsoft Intune client ID and client secret are required.",
                    "tenant": tenant,
                    "durationMs": 0,
                }));
            }
            let is_usgov = str_field(&cfg, "cloud") == "usgov";
            let (login, graph) = if is_usgov {
                (
                    "https://login.microsoftonline.us",
                    "https://graph.microsoft.us",
                )
            } else {
                (
                    "https://login.microsoftonline.com",
                    "https://graph.microsoft.com",
                )
            };
            let token_url = match base_url_override {
                Some(base) => format!("{}/{tenant}/oauth2/v2.0/token", base.trim_end_matches('/')),
                None => format!("{login}/{tenant}/oauth2/v2.0/token"),
            };
            let graph_base = base_url_override
                .map(|b| b.trim_end_matches('/'))
                .unwrap_or(graph);
            let body = format!(
                "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
                percent_encoding::utf8_percent_encode(
                    client_id,
                    percent_encoding::NON_ALPHANUMERIC
                ),
                percent_encoding::utf8_percent_encode(
                    client_secret,
                    percent_encoding::NON_ALPHANUMERIC
                ),
                percent_encoding::utf8_percent_encode(
                    &format!("{graph}/.default"),
                    percent_encoding::NON_ALPHANUMERIC
                ),
            );
            let resp = match http
                .post(&token_url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(body)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    return Ok(json!({
                        "provider": "intune",
                        "status": "fail",
                        "failureKind": "unavailable",
                        "message": format!("Could not reach Microsoft Entra ID: {}", scrub_secrets(&e.to_string(), &[client_secret])),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }));
                }
            };
            let code = resp.status().as_u16();
            let tok: Value = resp.json().await.unwrap_or(Value::Null);
            if !(200..300).contains(&code) {
                return Ok(json!({
                    "provider": "intune",
                    "status": "fail",
                    "failureKind": if code == 429 { "rate-limited" } else { "authentication" },
                    "message": format!("Microsoft Entra ID rejected credentials (HTTP {code})."),
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                }));
            }
            let Some(access_token) = tok.get("access_token").and_then(Value::as_str) else {
                return Ok(json!({
                    "provider": "intune",
                    "status": "fail",
                    "failureKind": "authentication",
                    "message": "Microsoft Entra ID did not return an access token.",
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                }));
            };
            let devices_url =
                format!("{graph_base}/v1.0/deviceManagement/managedDevices?$top=1&$count=true");
            match http
                .get(&devices_url)
                .header("Authorization", format!("Bearer {access_token}"))
                .header("ConsistencyLevel", "eventual")
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    let body: Value = r.json().await.unwrap_or(Value::Null);
                    let count = body
                        .get("@odata.count")
                        .and_then(Value::as_u64)
                        .or_else(|| {
                            body.get("value")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                        })
                        .unwrap_or(0);
                    Ok(json!({
                        "provider": "intune",
                        "status": "pass",
                        "message": format!("Connected to Microsoft Intune tenant \"{tenant}\"."),
                        "tenant": tenant,
                        "deviceCount": count,
                        "durationMs": elapsed_ms(started),
                    }))
                }
                Ok(r) => {
                    let gcode = r.status().as_u16();
                    Ok(json!({
                        "provider": "intune",
                        "status": "fail",
                        "failureKind": if gcode == 403 { "permission" } else if gcode == 401 { "authentication" } else { "unavailable" },
                        "message": format!("Microsoft Graph returned HTTP {gcode} reading managed devices."),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }))
                }
                Err(e) => Ok(json!({
                    "provider": "intune",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not reach Microsoft Graph: {}", scrub_secrets(&e.to_string(), &[client_secret, access_token])),
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                })),
            }
        }
        "workspace-one" => {
            let auth_method = str_field(&cfg, "authMethod");
            let base = base_url_override
                .map(|b| b.trim_end_matches('/').to_string())
                .unwrap_or_else(|| format!("https://{tenant}/API"));
            if auth_method == "basic" {
                let username = str_field(&cfg, "username");
                let password = str_field(&sec, "password");
                let api_key = str_field(&sec, "apiKey");
                if username.is_empty() || password.is_empty() || api_key.is_empty() {
                    return Ok(json!({
                        "provider": "workspace-one",
                        "status": "fail",
                        "failureKind": "settings",
                        "message": "Workspace ONE basic sign-in requires username, password, and API key.",
                        "tenant": tenant,
                        "durationMs": 0,
                    }));
                }
                let url = format!("{base}/mdm/devices/search?pagesize=1");
                match http
                    .get(&url)
                    .basic_auth(username, Some(password))
                    .header("aw-tenant-code", api_key)
                    .header("Accept", "application/json")
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => {
                        let body: Value = r.json().await.unwrap_or(Value::Null);
                        let count = body.get("Total").and_then(Value::as_u64).unwrap_or(0);
                        Ok(json!({
                            "provider": "workspace-one",
                            "status": "pass",
                            "message": format!("Connected to Workspace ONE tenant \"{tenant}\"."),
                            "tenant": tenant,
                            "deviceCount": count,
                            "durationMs": elapsed_ms(started),
                        }))
                    }
                    Ok(r) => {
                        let code = r.status().as_u16();
                        Ok(json!({
                            "provider": "workspace-one",
                            "status": "fail",
                            "failureKind": if code == 401 || code == 403 { "authentication" } else { "unavailable" },
                            "message": format!("Workspace ONE returned HTTP {code}."),
                            "tenant": tenant,
                            "durationMs": elapsed_ms(started),
                        }))
                    }
                    Err(e) => Ok(json!({
                        "provider": "workspace-one",
                        "status": "fail",
                        "failureKind": "unavailable",
                        "message": format!("Could not reach Workspace ONE: {}", scrub_secrets(&e.to_string(), &[password, api_key])),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    })),
                }
            } else {
                let client_id = str_field(&cfg, "clientId");
                let client_secret = str_field(&sec, "clientSecret");
                if client_id.is_empty() || client_secret.is_empty() {
                    return Ok(json!({
                        "provider": "workspace-one",
                        "status": "fail",
                        "failureKind": "settings",
                        "message": "Workspace ONE OAuth requires client ID and client secret.",
                        "tenant": tenant,
                        "durationMs": 0,
                    }));
                }
                let token_url = match base_url_override {
                    Some(b) => format!("{}/connect/token", b.trim_end_matches('/')),
                    None => {
                        let region = str_field(&cfg, "region");
                        let host = match region {
                            "emea" => "emea.uemauth.vmwservices.com",
                            "apac" => "apac.uemauth.vmwservices.com",
                            _ => "na.uemauth.vmwservices.com",
                        };
                        format!("https://{host}/connect/token")
                    }
                };
                let body = format!(
                    "grant_type=client_credentials&client_id={}&client_secret={}",
                    percent_encoding::utf8_percent_encode(
                        client_id,
                        percent_encoding::NON_ALPHANUMERIC
                    ),
                    percent_encoding::utf8_percent_encode(
                        client_secret,
                        percent_encoding::NON_ALPHANUMERIC
                    ),
                );
                let resp = match http
                    .post(&token_url)
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(body)
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        return Ok(json!({
                            "provider": "workspace-one",
                            "status": "fail",
                            "failureKind": "unavailable",
                            "message": format!("Could not reach Workspace ONE OAuth: {}", scrub_secrets(&e.to_string(), &[client_secret])),
                            "tenant": tenant,
                            "durationMs": elapsed_ms(started),
                        }));
                    }
                };
                if !resp.status().is_success() {
                    let code = resp.status().as_u16();
                    return Ok(json!({
                        "provider": "workspace-one",
                        "status": "fail",
                        "failureKind": if code == 401 || code == 403 || code == 400 { "authentication" } else { "unavailable" },
                        "message": format!("Workspace ONE OAuth returned HTTP {code}."),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }));
                }
                let tok: Value = resp.json().await.unwrap_or(Value::Null);
                let Some(access_token) = tok.get("access_token").and_then(Value::as_str) else {
                    return Ok(json!({
                        "provider": "workspace-one",
                        "status": "fail",
                        "failureKind": "authentication",
                        "message": "Workspace ONE OAuth did not return an access token.",
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }));
                };
                let url = format!("{base}/mdm/devices/search?pagesize=1");
                match http
                    .get(&url)
                    .header("Authorization", format!("Bearer {access_token}"))
                    .header("Accept", "application/json")
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => {
                        let body: Value = r.json().await.unwrap_or(Value::Null);
                        let count = body.get("Total").and_then(Value::as_u64).unwrap_or(0);
                        Ok(json!({
                            "provider": "workspace-one",
                            "status": "pass",
                            "message": format!("Connected to Workspace ONE tenant \"{tenant}\"."),
                            "tenant": tenant,
                            "deviceCount": count,
                            "durationMs": elapsed_ms(started),
                        }))
                    }
                    Ok(r) => {
                        let code = r.status().as_u16();
                        Ok(json!({
                            "provider": "workspace-one",
                            "status": "fail",
                            "failureKind": if code == 401 || code == 403 { "permission" } else { "unavailable" },
                            "message": format!("Workspace ONE returned HTTP {code}."),
                            "tenant": tenant,
                            "durationMs": elapsed_ms(started),
                        }))
                    }
                    Err(e) => Ok(json!({
                        "provider": "workspace-one",
                        "status": "fail",
                        "failureKind": "unavailable",
                        "message": format!("Could not reach Workspace ONE: {}", scrub_secrets(&e.to_string(), &[client_secret, access_token])),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    })),
                }
            }
        }
        "soti" => {
            let client_id = str_field(&cfg, "clientId");
            let username = str_field(&cfg, "username");
            let client_secret = str_field(&sec, "clientSecret");
            let password = str_field(&sec, "password");
            if client_id.is_empty()
                || username.is_empty()
                || client_secret.is_empty()
                || password.is_empty()
            {
                return Ok(json!({
                    "provider": "soti",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": "SOTI MobiControl requires client ID, client secret, username, and password.",
                    "tenant": tenant,
                    "durationMs": 0,
                }));
            }
            let base = base_url_override
                .map(|b| b.trim_end_matches('/').to_string())
                .unwrap_or_else(|| format!("https://{tenant}/MobiControl/api"));
            let token_url = format!("{base}/token");
            let form_body = format!(
                "grant_type=password&username={}&password={}",
                percent_encoding::utf8_percent_encode(username, percent_encoding::NON_ALPHANUMERIC),
                percent_encoding::utf8_percent_encode(password, percent_encoding::NON_ALPHANUMERIC),
            );
            let resp = match http
                .post(&token_url)
                .basic_auth(client_id, Some(client_secret))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form_body)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    return Ok(json!({
                        "provider": "soti",
                        "status": "fail",
                        "failureKind": "unavailable",
                        "message": format!("Could not reach SOTI MobiControl: {}", scrub_secrets(&e.to_string(), &[client_secret, password])),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }));
                }
            };
            if !resp.status().is_success() {
                let code = resp.status().as_u16();
                return Ok(json!({
                    "provider": "soti",
                    "status": "fail",
                    "failureKind": if code == 400 || code == 401 || code == 403 { "authentication" } else { "unavailable" },
                    "message": format!("SOTI MobiControl rejected credentials (HTTP {code})."),
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                }));
            }
            let tok: Value = resp.json().await.unwrap_or(Value::Null);
            let Some(access_token) = tok.get("access_token").and_then(Value::as_str) else {
                return Ok(json!({
                    "provider": "soti",
                    "status": "fail",
                    "failureKind": "authentication",
                    "message": "SOTI MobiControl did not return an access token.",
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                }));
            };
            let devices_url = format!("{base}/devices?take=1");
            match http
                .get(&devices_url)
                .header("Authorization", format!("Bearer {access_token}"))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    let body: Value = r.json().await.unwrap_or(Value::Null);
                    let count = body.as_array().map(|a| a.len() as u64).unwrap_or(0);
                    Ok(json!({
                        "provider": "soti",
                        "status": "pass",
                        "message": format!("Connected to SOTI MobiControl tenant \"{tenant}\"."),
                        "tenant": tenant,
                        "deviceCount": count,
                        "durationMs": elapsed_ms(started),
                    }))
                }
                Ok(r) => {
                    let code = r.status().as_u16();
                    Ok(json!({
                        "provider": "soti",
                        "status": "fail",
                        "failureKind": if code == 401 || code == 403 { "permission" } else { "unavailable" },
                        "message": format!("SOTI MobiControl returned HTTP {code} reading devices."),
                        "tenant": tenant,
                        "durationMs": elapsed_ms(started),
                    }))
                }
                Err(e) => Ok(json!({
                    "provider": "soti",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not reach SOTI MobiControl: {}", scrub_secrets(&e.to_string(), &[client_secret, password, access_token])),
                    "tenant": tenant,
                    "durationMs": elapsed_ms(started),
                })),
            }
        }
        _ => Ok(json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Unsupported device management provider.",
            "tenant": tenant,
            "durationMs": 0,
        })),
    }
}

/// Verifies a `DeviceManagementConnection` exists & is enabled, then queues a named
/// `"DeviceManagementConnection:Read"` job onto the `"Worker"` queue.
pub async fn enqueue_device_management_read_now(
    pool: &PgPool,
    project_id: &str,
    connection_id: &str,
) -> Result<Value, DomainError> {
    let pid = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(connection_id.trim())
        .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;

    let enabled: Option<bool> = sqlx::query_scalar(
        r#"SELECT "isEnabled"
           FROM "DeviceManagementConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not read device management connection: {e}"))
    })?;

    match enabled {
        None => {
            return Err(DomainError::NotFound(
                "Device management connection not found.".to_string(),
            ));
        }
        Some(false) => {
            return Err(DomainError::BadData(
                CONNECTION_DISABLED_MESSAGE.to_string(),
            ));
        }
        Some(true) => {}
    }

    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await.map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not initialize job queue schema: {e}"))
    })?;
    let mut job = EnqueueJob::new(
        WORKER_QUEUE_NAME,
        json!({
            "jobName": DEVICE_MANAGEMENT_READ_QUEUE,
            "data": {
                "connectionId": connection_id,
                "deviceManagementConnectionId": connection_id,
                "projectId": project_id,
            },
        }),
    );
    job.idempotency_key = Some(minute_bucket_key("device-management-read", connection_id));
    let job_id = queue.enqueue(&job).await.map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not queue device management read: {e}"))
    })?;
    Ok(json!({
        "queued": true,
        "connectionId": connection_id,
        "jobId": job_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::KeySize;

    #[test]
    fn secret_scrubbing_redacts_api_keys() {
        let scrubbed = scrub_secrets(
            "request failed with key super-secret-key-1234",
            &["super-secret-key-1234"],
        );
        assert!(!scrubbed.contains("super-secret-key-1234"));
        assert!(scrubbed.contains("[REDACTED]"));
    }

    #[test]
    fn cloud_settings_validation_accepts_dashboard_fields_and_rejects_malformed() {
        assert!(
            validate_cloud_test_settings("aws", &json!({ "roleArn": "bad" }), &json!({})).is_err()
        );
        assert!(validate_cloud_test_settings(
            "aws",
            &json!({ "roleArn": "arn:aws:iam::123456789012:role/OneUptime" }),
            &json!({})
        )
        .is_ok());
        // Dashboard sends accessKeyId in config, secretAccessKey in secrets!
        assert!(validate_cloud_test_settings(
            "aws",
            &json!({ "accessKeyId": "AKIA1234567890123456" }),
            &json!({ "secretAccessKey": "super-secret" })
        )
        .is_ok());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({ "tenantId": "bad", "clientId": "11111111-1111-4111-8111-111111111111" }),
            &json!({ "clientSecret": "sec" })
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": "11111111-1111-4111-8111-111111111111" }),
            &json!({ "clientSecret": "sec" })
        )
        .is_ok());
        // Dashboard sends serviceAccountJson in secrets!
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({ "serviceAccountJson": "{}" })
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({ "serviceAccountJson": r#"{"client_email":"sa@p.iam.gserviceaccount.com","private_key":"-----BEGIN PRIVATE KEY-----\nabc"}"# })
        )
        .is_ok());
        // Reject non-Google token_uri (SSRF guard)
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({ "serviceAccountJson": r#"{"client_email":"sa@p.iam.gserviceaccount.com","private_key":"k","token_uri":"https://evil.example/token"}"# })
        )
        .is_err());
    }

    #[test]
    fn decrypt_secrets_text_handles_encrypted_and_plaintext_json() -> Result<(), DomainError> {
        let encrypted = ou_crypto::encrypt(r#"{"apiKey":"meraki-secret-123"}"#, "test-enc-key");
        let decrypted = decrypt_secrets_text(&encrypted, Some("test-enc-key"), None)?;
        assert_eq!(
            decrypted.get("apiKey").and_then(Value::as_str),
            Some("meraki-secret-123")
        );

        let plain = decrypt_secrets_text(r#"{"apiKey":"plain-key"}"#, Some("test-enc-key"), None)?;
        assert_eq!(
            plain.get("apiKey").and_then(Value::as_str),
            Some("plain-key")
        );
        Ok(())
    }

    #[test]
    fn gcp_rsa_jwt_signing_works_with_generated_pkcs8_pem() -> Result<(), Box<dyn std::error::Error>>
    {
        let kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
        let der = kp.as_der().map_err(|_| "der export failed")?;
        let pem = format!(
            "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----",
            BASE64_STD.encode(der.as_ref())
        );
        let jwt = sign_gcp_service_account_jwt(
            "sa@demo.iam.gserviceaccount.com",
            &pem,
            "https://oauth2.googleapis.com/token",
            "https://www.googleapis.com/auth/monitoring.read",
            1_700_000_000,
        )?;
        assert_eq!(jwt.split('.').count(), 3);
        Ok(())
    }

    #[test]
    fn meraki_regions_map_all_five_partitions() {
        assert_eq!(
            meraki_region_spec("global").map(|r| r.api_base_url),
            Some("https://api.meraki.com/api/v1")
        );
        assert_eq!(
            meraki_region_spec("canada").map(|r| r.api_base_url),
            Some("https://api.meraki.ca/api/v1")
        );
        assert_eq!(
            meraki_region_spec("china").map(|r| r.api_base_url),
            Some("https://api.meraki.cn/api/v1")
        );
        assert_eq!(
            meraki_region_spec("india").map(|r| r.api_base_url),
            Some("https://api.meraki.in/api/v1")
        );
        assert_eq!(
            meraki_region_spec("us-fedramp").map(|r| r.api_base_url),
            Some("https://api.gov-meraki.com/api/v1")
        );
        assert!(meraki_region_spec("mars").is_none());
    }
}
