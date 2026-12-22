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

pub(super) use crate::cloud_parity::normalize_cloud_provider;
pub(super) use crate::state::{CloudConnectionClient, ConnectionTestContext, ControllerProber};
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use aws_lc_rs::rand::SystemRandom;
pub(super) use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
pub(super) use base64::engine::general_purpose::{
    STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL,
};
pub(super) use base64::Engine;
pub(super) use chrono::Utc;
pub(super) use ou_config::EnvSource;
pub(super) use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
pub(super) use ou_jobs::{EnqueueJob, PgJobQueue};
pub(super) use ou_notifications::sign_aws_sigv4;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, HashSet};
pub(super) use std::time::{Duration, Instant};
pub(super) use tokio::sync::OnceCell;
pub(super) use url::Url;
pub(super) use uuid::Uuid;

mod cloud;
mod device_management;
mod meraki;
#[cfg(test)]
mod tests;

pub use cloud::*;
pub use device_management::*;
pub use meraki::*;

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

/// Normalizes a device management provider string (`esper`, `intune`, `workspaceone`, `soti`).
pub fn normalize_device_management_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "esper" => Some("esper"),
        "intune" | "microsoft-intune" | "microsoft_intune" => Some("intune"),
        "workspace-one" | "workspace_one" | "workspaceone" | "ws1" => Some("workspaceone"),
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

/// The queue job that reads one connection (the schedulers' `jobOf`): its payload is ids only,
/// and it is tried once - the next read is the retry. At most one read of a connection waits or
/// runs, whether the schedule or a person asked, so none is read twice at once.
///
/// `id_field` is the name the connection's id has in the payload beside `connectionId`.
pub fn connection_read_job(
    job_name: &str,
    id_field: &str,
    connection_id: &str,
    project_id: &str,
) -> EnqueueJob {
    let mut data = serde_json::Map::new();
    data.insert("connectionId".to_string(), json!(connection_id));
    data.insert(id_field.to_string(), json!(connection_id));
    data.insert("projectId".to_string(), json!(project_id));
    let mut job = EnqueueJob::new(
        WORKER_QUEUE_NAME,
        json!({ "jobName": job_name, "data": data }),
    );
    job.max_attempts = 1;
    job.idempotency_key = Some(format!(
        "{}:{}",
        job_name.to_ascii_lowercase(),
        connection_id.trim().to_ascii_lowercase()
    ));
    job
}

/// The external id a project's AWS roles trust OneUptime with (Node's
/// `getAwsExternalIdForProject`): the one the setup command writes into a role's trust
/// policy, and the one every sign-in to the role sends.
pub fn derive_aws_external_id(project_id: &str) -> String {
    crate::cloud_savings::aws::external_id_for_project(project_id)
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

#[cfg(test)]
mod helper_tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn live_clients_shared_helpers_secrets_xml_sigv4_and_meraki_pagination_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Provider normalization
        assert_eq!(normalize_device_management_provider("Esper"), Some("esper"));
        assert_eq!(
            normalize_device_management_provider("microsoft-intune"),
            Some("intune")
        );
        assert_eq!(
            normalize_device_management_provider("ws1"),
            Some("workspaceone")
        );
        assert_eq!(
            normalize_device_management_provider("mobicontrol"),
            Some("soti")
        );
        assert_eq!(normalize_device_management_provider("unknown"), None);

        // Encrypted + plaintext + rotated secrets decryption
        let enc = ou_crypto::encrypt(r#"{"apiKey":"k1"}"#, "old-secret");
        let dec = decrypt_secrets_text(&enc, Some("new-secret"), Some("old-secret"))?;
        assert_eq!(dec.get("apiKey"), Some(&json!("k1")));
        assert!(decrypt_secrets_text("", None, None)?.is_empty());
        assert!(decrypt_secrets_text("null", None, None)?.is_empty());
        assert!(decrypt_secrets_text("[1,2]", None, None).is_err());
        assert!(decrypt_secrets_text("not-json", None, None).is_err());

        // Secret / settings merging & prototype pollution filtering
        let stored = json!({"a": "keep", "b": "drop"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let incoming = json!({"a": "  ", "b": null, "c": "new", "__proto__": "x"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let ms = merge_secrets_map(&stored, &incoming);
        assert_eq!(ms.get("a"), Some(&json!("keep")));
        assert!(!ms.contains_key("b"));
        assert_eq!(ms.get("c"), Some(&json!("new")));
        assert!(!ms.contains_key("__proto__"));
        let mc = merge_settings_map(&stored, &incoming);
        assert!(!mc.contains_key("__proto__"));
        assert_eq!(
            parse_optional_object(Some(&json!("{\"x\":1}"))).get("x"),
            Some(&json!(1))
        );
        assert!(parse_optional_object(None).is_empty());

        // XML extraction, scrubbing, role ARN, STS region, SigV4
        assert_eq!(
            extract_xml_tag("<Root><Code>Ok</Code></Root>", "Code").as_deref(),
            Some("Ok")
        );
        assert_eq!(extract_xml_tag("<Root><Code></Code></Root>", "Code"), None);
        assert_eq!(
            scrub_secrets("token=abcd1234", &["abcd1234", "ab"]),
            "token=[REDACTED]"
        );
        assert!(is_valid_aws_role_arn(
            "arn:aws:iam::123456789012:role/ReadOnly"
        ));
        assert!(is_valid_aws_role_arn(
            "arn:aws-cn:iam::123456789012:role/ReadOnly"
        ));
        assert!(!is_valid_aws_role_arn("arn:aws:iam::123:role/Bad"));
        assert_eq!(
            aws_sts_region_and_url(Some("arn:aws-us-gov:iam::123456789012:role/R")).0,
            "us-gov-west-1"
        );
        assert_eq!(
            aws_sts_region_and_url(Some("arn:aws-cn:iam::123456789012:role/R")).0,
            "cn-north-1"
        );
        let sig_hdrs = sign_aws_sigv4(
            "POST",
            "https://sts.us-east-1.amazonaws.com/",
            "us-east-1",
            "sts",
            "AKIAEXAMPLE",
            "SECRETEXAMPLE",
            Some("TOK"),
            b"Action=GetCallerIdentity",
            Utc::now(),
        )?;
        assert!(sig_hdrs.contains_key("authorization"));
        assert!(sig_hdrs.contains_key("x-amz-security-token"));

        // connection_read_job & external id
        let job = connection_read_job("Cloud:Read", "cloudConnectionId", "CID-1", "PID-1");
        assert_eq!(job.max_attempts, 1);
        assert_eq!(job.idempotency_key.as_deref(), Some("cloud:read:cid-1"));
        assert!(derive_aws_external_id("proj-1").starts_with("oneuptime-"));

        // Meraki safe redirect + paginated count against local Axum
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let p2_link = format!("<http://{addr}/p2>; rel=next");
        let app = Router::new()
            .route(
                "/p1",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "/p1-real".parse() {
                        h.insert("location", v);
                    }
                    (StatusCode::TEMPORARY_REDIRECT, h, String::new())
                }),
            )
            .route(
                "/p1-real",
                get(move || {
                    let link = p2_link.clone();
                    async move {
                        let mut h = HeaderMap::new();
                        if let Ok(v) = link.parse() {
                            h.insert("link", v);
                        }
                        (StatusCode::OK, h, json!([{"id": 1}, {"id": 2}]).to_string())
                    }
                }),
            )
            .route(
                "/p2",
                get(|| async { (StatusCode::OK, json!([{"id": 3}]).to_string()) }),
            )
            .route(
                "/off-host",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "https://evil.example/steal".parse() {
                        h.insert("location", v);
                    }
                    (StatusCode::TEMPORARY_REDIRECT, h, String::new())
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let http = build_http_client()?;
        let count = meraki_count_paginated(
            &http,
            &format!("http://{addr}/p1"),
            "mk-key",
            "meraki.com",
            Some("127.0.0.1"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(count, 3);
        let off = meraki_get_following_safe_redirects(
            &http,
            &format!("http://{addr}/off-host"),
            "mk-key",
            "meraki.com",
            Some("127.0.0.1"),
        )
        .await;
        assert!(off.is_err());
        Ok(())
    }
}
