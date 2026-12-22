//! Audit log export record formatting, destination validation, signing, and batch delivery.

use super::*;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ou_http_kit::tls::is_certificate_pem;
use ou_http_kit::{
    node_tls_config, node_tls_config_trusting, send_pinned_request_direct, CertificateCheck,
    RetryConfig, SsrfPolicy,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::Method;
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio_rustls::TlsConnector;
use url::Url;
use uuid::Uuid;

// ============================================================================
// Audit Log Export Record Formatting & Retry Backoff
// ============================================================================

/// Exponential retry backoff in minutes (`1, 2, 4, 8, 16, 32, 60`).
pub fn export_backoff_minutes(consecutive_failures: i32) -> i64 {
    let n = consecutive_failures.max(1) as u32;
    if n > 7 {
        return 60;
    }
    (1i64 << (n - 1)).min(60)
}

/// Converts a ClickHouse `AuditLogV2` JSON row into Node's versioned `AuditLogExportRecord`.
pub fn format_export_record(ch_row: &Value, schema_version: u8) -> Value {
    let version = if matches!(schema_version, 1..=3) {
        schema_version
    } else {
        1
    };
    let parsed_changes: Vec<Value> = match ch_row.get("changes") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_default(),
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };
    let changes: Vec<Value> = parsed_changes
        .into_iter()
        .map(|mut ch| {
            if let Some(obj) = ch.as_object_mut() {
                if version == 1 {
                    obj.remove("summary");
                } else if !obj.contains_key("summary") {
                    obj.insert("summary".to_string(), Value::Null);
                }
            }
            ch
        })
        .collect();

    let opt_str = |key: &str| -> Value {
        ch_row
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null)
    };
    let id_val = ch_row
        .get("_id")
        .or_else(|| ch_row.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let created_at_raw = ch_row
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let created_at = normalize_iso_timestamp(created_at_raw);

    let mut out = Map::new();
    out.insert("schemaVersion".to_string(), json!(version));
    out.insert("id".to_string(), json!(id_val));
    out.insert("createdAt".to_string(), json!(created_at));
    out.insert("projectId".to_string(), opt_str("projectId"));
    out.insert("action".to_string(), opt_str("action"));
    out.insert("resourceType".to_string(), opt_str("resourceType"));
    out.insert("resourceId".to_string(), opt_str("resourceId"));
    out.insert("resourceName".to_string(), opt_str("resourceName"));
    out.insert("rootResourceType".to_string(), opt_str("rootResourceType"));
    out.insert("rootResourceId".to_string(), opt_str("rootResourceId"));
    out.insert("userId".to_string(), opt_str("userId"));
    out.insert("userName".to_string(), opt_str("userName"));
    out.insert("userEmail".to_string(), opt_str("userEmail"));
    out.insert("userType".to_string(), opt_str("userType"));
    out.insert("apiKeyId".to_string(), opt_str("apiKeyId"));
    out.insert("apiKeyName".to_string(), opt_str("apiKeyName"));
    out.insert("mcpOAuthGrantId".to_string(), opt_str("mcpOAuthGrantId"));
    out.insert("mcpClientName".to_string(), opt_str("mcpClientName"));
    out.insert("workflowId".to_string(), opt_str("workflowId"));
    out.insert("workflowName".to_string(), opt_str("workflowName"));
    if version >= 3 {
        out.insert("workflowRunAs".to_string(), opt_str("workflowRunAs"));
        out.insert(
            "workflowRunAsCustomRoleName".to_string(),
            opt_str("workflowRunAsCustomRoleName"),
        );
        out.insert(
            "workflowRunAsGiverUserId".to_string(),
            opt_str("workflowRunAsGiverUserId"),
        );
        out.insert(
            "workflowRunAsGiverApiKeyId".to_string(),
            opt_str("workflowRunAsGiverApiKeyId"),
        );
        out.insert(
            "workflowRunAsGiverName".to_string(),
            opt_str("workflowRunAsGiverName"),
        );
    }
    out.insert("changes".to_string(), Value::Array(changes));
    Value::Object(out)
}

/// Builds a synthetic `action: "Test"` export record for `/audit-log-export/test`.
pub fn build_test_export_record(
    project_id: Option<Uuid>,
    schema_version: u8,
    now: DateTime<Utc>,
) -> Value {
    let raw = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": now.to_rfc3339(),
        "projectId": project_id.map(|id| id.to_string()),
        "action": "Test",
        "resourceType": "Audit Log Export",
        "resourceId": Uuid::nil().to_string(),
        "resourceName": "OneUptime audit log export connection test",
        "rootResourceType": "Audit Log Export",
        "rootResourceId": Uuid::nil().to_string(),
        "userType": "System",
        "changes": [],
    });
    format_export_record(&raw, schema_version)
}

fn normalize_iso_timestamp(raw: &str) -> String {
    if raw.contains('T') {
        return raw.to_string();
    }
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f") {
        return dt.and_utc().to_rfc3339();
    }
    raw.to_string()
}

/// Receipt returned after an audit log export destination confirms delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditExportDeliveryReceipt {
    /// Destination path / URL / endpoint where the batch was delivered.
    pub location: String,
    /// Human-readable confirmation sentence.
    pub message: String,
}

/// Error returned when delivering an audit log export batch fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditExportDeliveryError {
    /// Operator-facing explanation.
    pub message: String,
    /// True for transient errors (5xx, 408, 429, network) that should be retried.
    pub retryable: bool,
}

impl AuditExportDeliveryError {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }

    pub(super) fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }
}

fn cfg_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn normalize_folder(raw: Option<&str>, default_folder: &str) -> String {
    let base = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_folder);
    let stripped = base.trim_start_matches('/');
    if stripped.ends_with('/') {
        stripped.to_string()
    } else {
        format!("{stripped}/")
    }
}

fn records_to_ndjson(records: &[Value]) -> String {
    let mut out = String::new();
    for rec in records {
        out.push_str(&rec.to_string());
        out.push('\n');
    }
    out
}

/// Validates required configuration & secret fields for an audit log export destination.
pub fn validate_export_destination(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<(), AuditExportDeliveryError> {
    match dest_type {
        "webhook" => {
            let url = cfg_str(config, "url").ok_or_else(|| {
                AuditExportDeliveryError::permanent("Webhook destination requires a valid `url`.")
            })?;
            let parsed = Url::parse(url).map_err(|e| {
                AuditExportDeliveryError::permanent(format!("Invalid webhook URL: {e}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(AuditExportDeliveryError::permanent(
                    "Webhook URL must use http or https.",
                ));
            }
            Ok(())
        }
        "s3" | "s3-compatible" => {
            if cfg_str(config, "bucket").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "S3 destination requires `bucket`.",
                ));
            }
            if dest_type == "s3-compatible" && cfg_str(config, "endpoint").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "S3-compatible destination requires `endpoint`.",
                ));
            }
            if cfg_str(config, "accessKeyId").is_none()
                || cfg_str(secrets, "secretAccessKey").is_none()
            {
                return Err(AuditExportDeliveryError::permanent(
                    "S3 destination requires `accessKeyId` and `secretAccessKey`.",
                ));
            }
            Ok(())
        }
        "azure-blob-storage" => {
            if cfg_str(config, "accountName").is_none() || cfg_str(config, "container").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "Azure Blob Storage destination requires `accountName` and `container`.",
                ));
            }
            let auth = cfg_str(config, "authentication").unwrap_or("sas");
            match auth {
                "access-key" => {
                    if cfg_str(secrets, "accountKey").is_none() {
                        return Err(AuditExportDeliveryError::permanent(
                            "Azure Blob Storage access-key authentication requires `accountKey`.",
                        ));
                    }
                }
                _ => {
                    if cfg_str(secrets, "sasToken").is_none() {
                        return Err(AuditExportDeliveryError::permanent(
                            "Azure Blob Storage SAS authentication requires `sasToken`.",
                        ));
                    }
                }
            }
            Ok(())
        }
        "google-cloud-storage" => {
            if cfg_str(config, "bucket").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "Google Cloud Storage destination requires `bucket`.",
                ));
            }
            if cfg_str(secrets, "serviceAccountJson").is_none()
                && cfg_str(secrets, "accessToken").is_none()
            {
                return Err(AuditExportDeliveryError::permanent(
                    "Google Cloud Storage destination requires `serviceAccountJson`.",
                ));
            }
            Ok(())
        }
        "syslog" => {
            if cfg_str(config, "host").is_none() {
                return Err(AuditExportDeliveryError::permanent(
                    "Syslog destination requires `host`.",
                ));
            }
            let protocol = cfg_str(config, "protocol").unwrap_or("tls");
            if !matches!(protocol, "tcp" | "udp" | "tls") {
                return Err(AuditExportDeliveryError::permanent(
                    "Syslog protocol must be `tls`, `tcp`, or `udp`.",
                ));
            }
            if let Some(ca) = cfg_str(config, "caCertificate") {
                if !is_certificate_pem(ca) {
                    return Err(AuditExportDeliveryError::permanent(
                        "Syslog `caCertificate` must be a valid PEM certificate.",
                    ));
                }
            }
            Ok(())
        }
        other => Err(AuditExportDeliveryError::permanent(format!(
            "Unsupported audit log export destination type: `{other}`."
        ))),
    }
}

/// Computes `sha256=<hex>` HMAC-SHA256 webhook signature (`signWebhookBody`).
pub fn sign_webhook_body(secret: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let sig = hmac::sign(&key, body);
    format!("sha256={}", hex::encode(sig.as_ref()))
}

fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> Vec<u8> {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().to_vec()
}

/// Whose request to an S3 API it is, and where.
#[derive(Clone, Copy)]
pub struct S3SigningKey<'a> {
    /// The bucket's region.
    pub region: &'a str,
    /// The access key's ID.
    pub access_key_id: &'a str,
    /// The access key's secret.
    pub secret_access_key: &'a str,
}

/// Never prints the secret.
impl fmt::Debug for S3SigningKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3SigningKey")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// A request to an S3 API, as its signature covers it.
#[derive(Debug, Clone, Copy)]
pub struct S3Request<'a> {
    /// Its HTTP method.
    pub method: &'a str,
    /// Its path, encoded.
    pub path: &'a str,
    /// Its query, encoded and in order.
    pub query: &'a str,
    /// Its `Host` header.
    pub host: &'a str,
    /// Its own `x-amz-*` headers, beside the ones the signature adds.
    pub headers: &'a [(&'a str, &'a str)],
    /// The SHA-256 of its body, in hexadecimal.
    pub payload_sha256: &'a str,
}

impl S3SigningKey<'_> {
    /// The headers that sign a request (AWS Signature Version 4): `x-amz-date`,
    /// `x-amz-content-sha256` and `Authorization`.
    pub fn sign(&self, request: &S3Request<'_>, now: DateTime<Utc>) -> Vec<(String, String)> {
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let mut headers = vec![
            ("host", request.host),
            ("x-amz-content-sha256", request.payload_sha256),
            ("x-amz-date", &amz_date),
        ];
        headers.extend_from_slice(request.headers);
        headers.sort_unstable();
        let canonical_headers: String = headers
            .iter()
            .map(|(name, value)| format!("{name}:{value}\n"))
            .collect();
        let names: Vec<&str> = headers.iter().map(|(name, _)| *name).collect();
        let signed_headers = names.join(";");
        let S3Request {
            method,
            path,
            query,
            payload_sha256,
            ..
        } = request;
        let canonical_request = format!(
            "{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let canonical_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));
        let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{canonical_hash}");

        let k_date = hmac_sha256_bytes(
            format!("AWS4{}", self.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        );
        let k_region = hmac_sha256_bytes(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256_bytes(&k_region, b"s3");
        let k_signing = hmac_sha256_bytes(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256_bytes(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key_id
        );
        vec![
            ("x-amz-date".to_string(), amz_date),
            (
                "x-amz-content-sha256".to_string(),
                payload_sha256.to_string(),
            ),
            ("Authorization".to_string(), authorization),
        ]
    }
}

/// Resolves the Azure Blob Storage host for `account_name` and `cloud` (`public`/`usgov`/`china`).
pub fn azure_blob_host(account_name: &str, cloud: Option<&str>) -> String {
    let suffix = match cloud.unwrap_or("public") {
        "usgov" => "blob.core.usgovcloudapi.net",
        "china" => "blob.core.chinacloudapi.cn",
        _ => "blob.core.windows.net",
    };
    format!("{account_name}.{suffix}")
}

/// Builds an Azure Storage SharedKey authorization header for `PUT` Block Blob / `GET` / `DELETE`.
#[allow(clippy::too_many_arguments)]
pub fn sign_azure_shared_key(
    method: &str,
    account_name: &str,
    account_key_b64: &str,
    canonicalized_resource: &str,
    content_length: Option<u64>,
    content_type: &str,
    x_ms_headers: &[(&str, &str)],
) -> Result<String, String> {
    let key_bytes = BASE64_STD
        .decode(account_key_b64.trim())
        .map_err(|e| format!("Invalid Azure accountKey base64: {e}"))?;
    let len_str = content_length
        .filter(|&n| n > 0)
        .map(|n| n.to_string())
        .unwrap_or_default();
    let mut sorted_ms: Vec<(&str, &str)> = x_ms_headers.to_vec();
    sorted_ms.sort_by_key(|(k, _)| *k);
    let canonical_headers: String = sorted_ms
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect();
    let string_to_sign = format!(
        "{method}\n\n\n{len_str}\n\n{content_type}\n\n\n\n\n\n\n{canonical_headers}{canonicalized_resource}"
    );
    let sig = hmac_sha256_bytes(&key_bytes, string_to_sign.as_bytes());
    Ok(format!(
        "SharedKey {account_name}:{}",
        BASE64_STD.encode(sig)
    ))
}

/// Percent-encodes an object key path while preserving `/` separators.
pub fn encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

/// Percent-encodes a single URL query parameter value.
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

pub(super) async fn resolve_url_ips(parsed: &Url) -> Result<Vec<IpAddr>, AuditExportDeliveryError> {
    let host = parsed.host_str().unwrap_or_default();
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let port = parsed.port_or_known_default().unwrap_or(443);
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    tokio::net::lookup_host((bare_host, port))
        .await
        .map(|addrs| addrs.map(|a| a.ip()).collect())
        .map_err(|e| AuditExportDeliveryError::transient(format!("DNS lookup failed: {e}")))
}

pub(super) async fn send_ssrf_checked(
    policy: &SsrfPolicy,
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Bytes>,
) -> Result<(u16, String), AuditExportDeliveryError> {
    let parsed = policy
        .validate_url(url)
        .map_err(|e| AuditExportDeliveryError::permanent(e.to_string()))?;
    let ips = resolve_url_ips(&parsed).await?;
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(30),
        ..RetryConfig::default()
    };
    match send_pinned_request_direct(policy, &retry, method, url, ips, headers, body).await {
        Ok(resp) => {
            let status = resp.status.as_u16();
            let text = String::from_utf8_lossy(&resp.body)
                .chars()
                .take(400)
                .collect();
            Ok((status, text))
        }
        Err(err) => {
            let msg = err.to_string();
            let retryable = !msg.contains("SSRF") && !msg.contains("blocked");
            Err(AuditExportDeliveryError {
                message: msg,
                retryable,
            })
        }
    }
}

pub(super) fn classify_http_failure(
    service: &str,
    status: u16,
    detail: &str,
) -> AuditExportDeliveryError {
    let retryable = status == 408 || status == 429 || status >= 500;
    let suffix = if detail.trim().is_empty() {
        String::new()
    } else {
        format!(" Response: {}", detail.trim())
    };
    AuditExportDeliveryError {
        message: format!("{service} rejected the audit log export (HTTP {status}).{suffix}"),
        retryable,
    }
}

fn parse_pem_der(pem: &str) -> Result<Vec<u8>, String> {
    let normalized = pem.replace("\\n", "\n");
    let body: String = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    BASE64_STD
        .decode(body)
        .map_err(|e| format!("Invalid PEM private key base64: {e}"))
}

pub(super) async fn fetch_gcs_access_token(
    policy: &SsrfPolicy,
    service_account_json: &str,
    now: DateTime<Utc>,
) -> Result<String, AuditExportDeliveryError> {
    #[derive(Deserialize)]
    struct ServiceAccount {
        client_email: String,
        private_key: String,
        #[serde(default)]
        token_uri: Option<String>,
    }
    let sa: ServiceAccount = serde_json::from_str(service_account_json).map_err(|e| {
        AuditExportDeliveryError::permanent(format!("Invalid Google serviceAccountJson: {e}"))
    })?;
    let token_uri = sa
        .token_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://oauth2.googleapis.com/token");
    let der = parse_pem_der(&sa.private_key).map_err(AuditExportDeliveryError::permanent)?;
    let key_pair = RsaKeyPair::from_pkcs8(&der).map_err(|_| {
        AuditExportDeliveryError::permanent(
            "Invalid RSA PKCS#8 private_key in Google serviceAccountJson.",
        )
    })?;
    let header_b64 = BASE64_URL.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let iat = now.timestamp();
    let claims = json!({
        "iss": sa.client_email,
        "scope": "https://www.googleapis.com/auth/devstorage.read_write",
        "aud": token_uri,
        "iat": iat,
        "exp": iat + 3600,
    });
    let claims_b64 = BASE64_URL.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        )
        .map_err(transient_err)?;
    let assertion = format!("{signing_input}.{}", BASE64_URL.encode(&sig));
    let form_body = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let (status, body) = send_ssrf_checked(
        policy,
        Method::POST,
        token_uri,
        headers,
        Some(Bytes::from(form_body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure(
            "Google OAuth token endpoint",
            status,
            &body,
        ));
    }
    let parsed: Value = serde_json::from_str(&body).map_err(|e| {
        AuditExportDeliveryError::transient(format!("Invalid Google OAuth token JSON: {e}"))
    })?;
    parsed["access_token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            AuditExportDeliveryError::transient(
                "Google OAuth response did not include `access_token`.",
            )
        })
}

/// Formats one audit log record as an RFC 5424 syslog message (`<110>1 ...`).
pub fn format_rfc5424_syslog_message(hostname: &str, record: &Value, now: DateTime<Utc>) -> String {
    let ts = record
        .get("createdAt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| now.to_rfc3339());
    let clean_host = if hostname.trim().is_empty() {
        "oneuptime"
    } else {
        hostname.trim()
    };
    format!(
        "<{AUDIT_LOG_EXPORT_SYSLOG_PRIORITY}>1 {ts} {clean_host} oneuptime - audit-log - {}",
        record
    )
}

/// Frames an RFC 5424 syslog message with octet counting (`<len> <msg>`) or newline (`<msg>\n`).
pub fn frame_syslog_message(message: &str, framing: &str) -> String {
    if framing == "newline" {
        format!("{message}\n")
    } else {
        format!("{} {message}", message.len())
    }
}

/// Delivers one batch of formatted [`AuditLogExportRecord`] JSON objects to the configured
/// destination (`webhook`, `s3`, `s3-compatible`, `azure-blob-storage`, `google-cloud-storage`,
/// `syslog`). Never fakes success!
#[allow(clippy::too_many_arguments)]
pub async fn deliver_audit_export_batch(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    validate_export_destination(dest_type, config, secrets)?;
    if records.is_empty() {
        return Err(AuditExportDeliveryError::permanent(
            "Refusing to deliver an empty audit log export batch.",
        ));
    }

    match dest_type {
        "webhook" => deliver_webhook_batch(config, secrets, batch_id, records, ssrf_policy).await,
        "s3" | "s3-compatible" => {
            deliver_s3_batch(
                dest_type,
                config,
                secrets,
                batch_id,
                records,
                ssrf_policy,
                is_test,
                now,
            )
            .await
        }
        "azure-blob-storage" => {
            deliver_azure_batch(
                config,
                secrets,
                batch_id,
                records,
                ssrf_policy,
                is_test,
                now,
            )
            .await
        }
        "google-cloud-storage" => {
            deliver_gcs_batch(
                config,
                secrets,
                batch_id,
                records,
                ssrf_policy,
                is_test,
                now,
            )
            .await
        }
        _ => deliver_syslog_batch(config, records, ssrf_policy, now).await,
    }
}

/// Retries [`deliver_audit_export_batch`] up to `max_attempts` on retryable failures.
#[allow(clippy::too_many_arguments)]
pub async fn deliver_audit_export_batch_with_retries(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
    max_attempts: usize,
    retry_delay: Duration,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let attempts = max_attempts.max(1);
    let mut last_err = AuditExportDeliveryError::permanent("Audit log export delivery failed.");
    for attempt in 0..attempts {
        match deliver_audit_export_batch(
            dest_type,
            config,
            secrets,
            batch_id,
            records,
            ssrf_policy,
            is_test,
            now,
        )
        .await
        {
            Ok(receipt) => return Ok(receipt),
            Err(err) => {
                let retryable = err.retryable;
                last_err = err;
                if !retryable || attempt + 1 >= attempts {
                    break;
                }
                if !retry_delay.is_zero() {
                    tokio::time::sleep(retry_delay).await;
                }
            }
        }
    }
    Err(last_err)
}

async fn deliver_webhook_batch(
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let url = cfg_str(config, "url").unwrap_or_default();
    let body_format = cfg_str(config, "bodyFormat").unwrap_or("json-array");
    let header_name_str =
        cfg_str(config, "headerName").unwrap_or(AUDIT_LOG_EXPORT_DEFAULT_WEBHOOK_HEADER);
    let header_value = cfg_str(secrets, "headerValue");
    let signing_secret = cfg_str(secrets, "signingSecret");

    // Iterative stack so HTTP 413 Payload Too Large splits the batch without async recursion.
    let mut chunks: Vec<(usize, usize)> = vec![(0, records.len())];
    while let Some((start, end)) = chunks.pop() {
        let slice = &records[start..end];
        let (payload, content_type) = if body_format == "ndjson" {
            (records_to_ndjson(slice), "application/x-ndjson")
        } else {
            (Value::Array(slice.to_vec()).to_string(), "application/json")
        };
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        headers.insert(
            HeaderName::from_static("x-oneuptime-event"),
            HeaderValue::from_static(AUDIT_LOG_EXPORT_WEBHOOK_EVENT),
        );
        insert_header(
            &mut headers,
            HeaderName::from_static("x-oneuptime-batch-id"),
            batch_id,
        );
        insert_header(
            &mut headers,
            HeaderName::from_static("x-oneuptime-entry-count"),
            &slice.len().to_string(),
        );
        if let Some(secret) = signing_secret {
            let sig = sign_webhook_body(secret, payload.as_bytes());
            insert_header(
                &mut headers,
                HeaderName::from_static("x-oneuptime-signature"),
                &sig,
            );
        }
        if let Some(cred) = header_value {
            let hdr_name = HeaderName::from_bytes(header_name_str.as_bytes()).map_err(|_| {
                AuditExportDeliveryError::permanent("Invalid webhook credential headerName.")
            })?;
            let hdr_val = HeaderValue::from_str(cred).map_err(|_| {
                AuditExportDeliveryError::permanent("Invalid webhook credential headerValue.")
            })?;
            headers.insert(hdr_name, hdr_val);
        }

        let (status, detail) = send_ssrf_checked(
            ssrf_policy,
            Method::POST,
            url,
            headers,
            Some(Bytes::from(payload)),
        )
        .await?;
        if (200..300).contains(&status) {
            continue;
        }
        if status == 413 && slice.len() > 1 {
            let mid = start + slice.len() / 2;
            chunks.push((mid, end));
            chunks.push((start, mid));
            continue;
        }
        return Err(classify_http_failure(
            "The webhook endpoint",
            status,
            &detail,
        ));
    }

    Ok(AuditExportDeliveryReceipt {
        location: url.to_string(),
        message: format!("Delivered {} audit log entry(ies) to {url}.", records.len()),
    })
}

fn build_export_object_key(
    folder: &str,
    batch_id: &str,
    is_test: bool,
    now: DateTime<Utc>,
) -> String {
    if is_test {
        format!("{folder}.oneuptime-audit-log-export-test.ndjson")
    } else {
        format!(
            "{folder}{}/{}/{}/{batch_id}.ndjson",
            now.format("%Y"),
            now.format("%m"),
            now.format("%d")
        )
    }
}

pub(super) fn resolve_s3_export_target(
    bucket: &str,
    region: &str,
    endpoint: Option<&str>,
    encoded_key: &str,
) -> Result<(String, String, String), AuditExportDeliveryError> {
    if let Some(ep) = endpoint {
        let ep_trim = ep.trim_end_matches('/');
        let parsed = Url::parse(ep_trim).map_err(|e| {
            AuditExportDeliveryError::permanent(format!("Invalid S3 endpoint: {e}"))
        })?;
        let base_path = parsed.path().trim_end_matches('/');
        let uri = format!("{base_path}/{bucket}/{encoded_key}");
        let host_hdr = match parsed.port() {
            Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or_default()),
            None => parsed.host_str().unwrap_or_default().to_string(),
        };
        Ok((format!("{ep_trim}/{bucket}/{encoded_key}"), uri, host_hdr))
    } else {
        let host_hdr = format!("{bucket}.s3.{region}.amazonaws.com");
        let uri = format!("/{encoded_key}");
        Ok((format!("https://{host_hdr}{uri}"), uri, host_hdr))
    }
}

pub(super) fn resolve_azure_export_base_url(
    account: &str,
    cloud: Option<&str>,
    endpoint: Option<&str>,
) -> String {
    match endpoint {
        Some(ep) => ep.trim_end_matches('/').to_string(),
        None => format!("https://{}", azure_blob_host(account, cloud)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn deliver_s3_batch(
    dest_type: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let bucket = cfg_str(config, "bucket").unwrap_or_default();
    let region = cfg_str(config, "region").unwrap_or("us-east-1");
    let access_key = cfg_str(config, "accessKeyId").unwrap_or_default();
    let secret_key = cfg_str(secrets, "secretAccessKey").unwrap_or_default();
    let folder = normalize_folder(cfg_str(config, "folder"), AUDIT_LOG_EXPORT_DEFAULT_FOLDER);
    let key = build_export_object_key(&folder, batch_id, is_test, now);
    let encoded_key = encode_uri_path(&key);

    let (url, canonical_uri, host) =
        resolve_s3_export_target(bucket, region, cfg_str(config, "endpoint"), &encoded_key)?;
    let _ = dest_type;

    let body = records_to_ndjson(records);
    let payload_sha256 = hex::encode(Sha256::digest(body.as_bytes()));
    let key_of_bucket = S3SigningKey {
        region,
        access_key_id: access_key,
        secret_access_key: secret_key,
    };
    let signed = key_of_bucket.sign(
        &S3Request {
            method: "PUT",
            path: &canonical_uri,
            query: "",
            host: &host,
            headers: &[],
            payload_sha256: &payload_sha256,
        },
        now,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    for (k, v) in signed {
        insert_header_pair(&mut headers, &k, &v);
    }

    let (status, detail) = send_ssrf_checked(
        ssrf_policy,
        Method::PUT,
        &url,
        headers,
        Some(Bytes::from(body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure("S3 storage", status, &detail));
    }
    let location = format!("s3://{bucket}/{key}");
    Ok(AuditExportDeliveryReceipt {
        location: location.clone(),
        message: format!("A file was written to {location}."),
    })
}

async fn deliver_azure_batch(
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let account = cfg_str(config, "accountName").unwrap_or_default();
    let container = cfg_str(config, "container").unwrap_or_default();
    let cloud = cfg_str(config, "cloud");
    let auth = cfg_str(config, "authentication").unwrap_or("sas");
    let folder = normalize_folder(cfg_str(config, "folder"), AUDIT_LOG_EXPORT_DEFAULT_FOLDER);
    let key = build_export_object_key(&folder, batch_id, is_test, now);
    let encoded_key = encode_uri_path(&key);
    let base_url = resolve_azure_export_base_url(account, cloud, cfg_str(config, "endpoint"));

    let body = records_to_ndjson(records);
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(
        HeaderName::from_static("x-ms-blob-type"),
        HeaderValue::from_static("BlockBlob"),
    );
    headers.insert(
        HeaderName::from_static("x-ms-version"),
        HeaderValue::from_static("2022-11-02"),
    );

    let url = if auth == "access-key" {
        let key_b64 = cfg_str(secrets, "accountKey").unwrap_or_default();
        let x_ms_date = now.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        insert_header(
            &mut headers,
            HeaderName::from_static("x-ms-date"),
            &x_ms_date,
        );
        let canonical_res = format!("/{account}/{container}/{encoded_key}");
        let auth_hdr = sign_azure_shared_key(
            "PUT",
            account,
            key_b64,
            &canonical_res,
            Some(body.len() as u64),
            "application/x-ndjson",
            &[
                ("x-ms-blob-type", "BlockBlob"),
                ("x-ms-date", &x_ms_date),
                ("x-ms-version", "2022-11-02"),
            ],
        )
        .map_err(AuditExportDeliveryError::permanent)?;
        insert_header(
            &mut headers,
            HeaderName::from_static("authorization"),
            &auth_hdr,
        );
        format!("{base_url}/{container}/{encoded_key}")
    } else {
        let sas = cfg_str(secrets, "sasToken")
            .unwrap_or_default()
            .trim_start_matches('?');
        format!("{base_url}/{container}/{encoded_key}?{sas}")
    };

    let (status, detail) = send_ssrf_checked(
        ssrf_policy,
        Method::PUT,
        &url,
        headers,
        Some(Bytes::from(body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure("Azure Blob Storage", status, &detail));
    }
    let location = format!("azure://{account}/{container}/{key}");
    Ok(AuditExportDeliveryReceipt {
        location: location.clone(),
        message: format!("A file was written to {location}."),
    })
}

async fn deliver_gcs_batch(
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
    batch_id: &str,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    is_test: bool,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let bucket = cfg_str(config, "bucket").unwrap_or_default();
    let folder = normalize_folder(cfg_str(config, "folder"), AUDIT_LOG_EXPORT_DEFAULT_FOLDER);
    let key = build_export_object_key(&folder, batch_id, is_test, now);
    let token = if let Some(direct) = cfg_str(secrets, "accessToken") {
        direct.to_string()
    } else {
        let sa_json = cfg_str(secrets, "serviceAccountJson").unwrap_or_default();
        fetch_gcs_access_token(ssrf_policy, sa_json, now).await?
    };
    let endpoint = cfg_str(config, "endpoint")
        .map(|s| s.trim_end_matches('/'))
        .unwrap_or("https://storage.googleapis.com");
    let url = format!(
        "{endpoint}/upload/storage/v1/b/{}/o?uploadType=media&name={}",
        encode_uri_component(bucket),
        encode_uri_component(&key)
    );
    let body = records_to_ndjson(records);
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    insert_header(
        &mut headers,
        HeaderName::from_static("authorization"),
        &format!("Bearer {token}"),
    );

    let (status, detail) = send_ssrf_checked(
        ssrf_policy,
        Method::POST,
        &url,
        headers,
        Some(Bytes::from(body)),
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(classify_http_failure(
            "Google Cloud Storage",
            status,
            &detail,
        ));
    }
    let location = format!("gs://{bucket}/{key}");
    Ok(AuditExportDeliveryReceipt {
        location: location.clone(),
        message: format!("A file was written to {location}."),
    })
}

const SYSLOG_UDP_NAME_LIMIT: usize = 128;
const SYSLOG_UDP_VALUE_LIMITS: &[usize] = &[4096, 1024, 256, 64, 16];
const SYSLOG_UDP_SHORTENED_NAMES: &[&str] = &[
    "resourceName",
    "userName",
    "userEmail",
    "apiKeyName",
    "mcpClientName",
    "workflowName",
    "workflowRunAsCustomRoleName",
    "workflowRunAsGiverName",
];

/// Returns the longest UTF-8 prefix of `text` whose byte length is at most `max_bytes`.
pub(super) fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn limit_syslog_text(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix} [… {} more characters]", total - max_chars)
}

fn shorten_syslog_change_value(value: &Value, max_chars: usize) -> Value {
    match value {
        Value::String(s) => Value::String(limit_syslog_text(s, max_chars)),
        Value::Array(_) | Value::Object(_) => {
            let serialized = value.to_string();
            if serialized.len() > max_chars {
                Value::String(format!("[{} bytes of JSON]", serialized.len()))
            } else {
                value.clone()
            }
        }
        other => other.clone(),
    }
}

fn shorten_syslog_change(change: &Value, max_chars: usize) -> Value {
    let Some(obj) = change.as_object() else {
        return change.clone();
    };
    let mut out = obj.clone();
    for key in ["oldValue", "newValue"] {
        if let Some(val) = obj.get(key) {
            out.insert(key.to_string(), shorten_syslog_change_value(val, max_chars));
        }
    }
    if let Some(Value::Array(lines)) = obj.get("summary") {
        let line_limit = (max_chars / 64).max(1);
        let mut kept: Vec<Value> = lines
            .iter()
            .take(line_limit)
            .map(|line| match line {
                Value::String(s) => Value::String(limit_syslog_text(s, max_chars)),
                other => other.clone(),
            })
            .collect();
        if lines.len() > line_limit {
            kept.push(Value::String(format!(
                "[… {} more lines]",
                lines.len() - line_limit
            )));
        }
        out.insert("summary".to_string(), Value::Array(kept));
    }
    Value::Object(out)
}

/// Fits one RFC 5424 syslog UDP datagram into `max_bytes`: shortens change values and name
/// fields first (keeping valid JSON as Node's `fitSyslogMessage` does), then trims the change
/// list with a left-out count marker, and finally guarantees valid UTF-8 within `max_bytes`.
pub(super) fn fit_syslog_udp_message(
    hostname: &str,
    record: &Value,
    now: DateTime<Utc>,
    max_bytes: usize,
) -> String {
    let whole = format_rfc5424_syslog_message(hostname, record, now);
    if whole.len() <= max_bytes {
        return whole;
    }
    let mut best = whole;
    if let Some(obj) = record.as_object() {
        let mut named = obj.clone();
        for &key in SYSLOG_UDP_SHORTENED_NAMES {
            if let Some(Value::String(text)) = obj.get(key) {
                named.insert(
                    key.to_string(),
                    Value::String(limit_syslog_text(text, SYSLOG_UDP_NAME_LIMIT)),
                );
            }
        }
        let orig_changes = obj
            .get("changes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut shortest_changes = orig_changes.clone();
        for &limit in SYSLOG_UDP_VALUE_LIMITS {
            shortest_changes = orig_changes
                .iter()
                .map(|ch| shorten_syslog_change(ch, limit))
                .collect();
            let mut candidate = named.clone();
            if obj.contains_key("changes") {
                candidate.insert(
                    "changes".to_string(),
                    Value::Array(shortest_changes.clone()),
                );
            }
            let msg = format_rfc5424_syslog_message(hostname, &Value::Object(candidate), now);
            if msg.len() <= max_bytes {
                return msg;
            }
            best = msg;
        }
        if !shortest_changes.is_empty() {
            let schema_version = obj
                .get("schemaVersion")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let build_kept = |kept: usize| {
                let omitted = shortest_changes.len() - kept;
                let noun = if omitted == 1 { "change" } else { "changes" };
                let more = if kept > 0 { "more " } else { "" };
                let mut marker = Map::new();
                marker.insert(
                    "field".to_string(),
                    Value::String(format!("[… {omitted} {more}{noun}]")),
                );
                if schema_version >= 2 {
                    marker.insert("summary".to_string(), Value::Null);
                }
                let mut list = shortest_changes[..kept].to_vec();
                list.push(Value::Object(marker));
                let mut candidate = named.clone();
                candidate.insert("changes".to_string(), Value::Array(list));
                format_rfc5424_syslog_message(hostname, &Value::Object(candidate), now)
            };
            let mut low = 0usize;
            let mut high = shortest_changes.len() - 1;
            let mut fitted: Option<String> = None;
            while low <= high {
                let mid = low + (high - low) / 2;
                let msg = build_kept(mid);
                if msg.len() <= max_bytes {
                    fitted = Some(msg);
                    low = mid + 1;
                } else if mid == 0 {
                    break;
                } else {
                    high = mid - 1;
                }
            }
            if let Some(msg) = fitted {
                return msg;
            }
            best = build_kept(0);
        }
    }
    truncate_utf8_bytes(&best, max_bytes).to_string()
}

fn strip_host_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed)
}

/// Parses the bare syslog host (DNS name or IP literal) into a rustls TLS [`ServerName`] for SNI
/// and certificate verification.
pub(super) fn syslog_server_name(
    host: &str,
) -> Result<ServerName<'static>, AuditExportDeliveryError> {
    let bare = strip_host_brackets(host);
    ServerName::try_from(bare.to_string()).map_err(|_| {
        AuditExportDeliveryError::permanent(format!(
            "Syslog host `{bare}` is not a valid TLS server name."
        ))
    })
}

fn build_syslog_tls_connector(
    ca_certificate: Option<&str>,
) -> Result<TlsConnector, AuditExportDeliveryError> {
    let tls_cfg = match ca_certificate {
        Some(ca) => node_tls_config_trusting(CertificateCheck::Required, ca),
        None => node_tls_config(CertificateCheck::Required),
    }
    .map_err(AuditExportDeliveryError::permanent)?;
    Ok(TlsConnector::from(Arc::new(tls_cfg)))
}

fn classify_syslog_tls_error(err: std::io::Error) -> AuditExportDeliveryError {
    let is_cert_error = err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|tls_err| {
            matches!(
                tls_err,
                rustls::Error::InvalidCertificate(_)
                    | rustls::Error::NoApplicationProtocol
                    | rustls::Error::InappropriateHandshakeMessage { .. }
            )
        });
    if is_cert_error {
        return AuditExportDeliveryError::permanent(format!(
            "Syslog TLS certificate verification failed: {err}"
        ));
    }
    transient_err(err)
}

async fn write_syslog_frames<S: AsyncWrite + Unpin>(
    stream: &mut S,
    records: &[Value],
    framing: &str,
    now: DateTime<Utc>,
) -> Result<(), AuditExportDeliveryError> {
    for rec in records {
        let msg = format_rfc5424_syslog_message("oneuptime", rec, now);
        let framed = frame_syslog_message(&msg, framing);
        stream
            .write_all(framed.as_bytes())
            .await
            .map_err(transient_err)?;
    }
    stream.flush().await.map_err(transient_err)?;
    stream.shutdown().await.map_err(transient_err)?;
    Ok(())
}

/// Validates the syslog host against `policy`, resolves any hostname via DNS, validates every
/// resolved IP against `policy`, and returns pinned `SocketAddr`s so dialing never re-resolves.
pub(super) async fn resolve_syslog_addrs(
    policy: &SsrfPolicy,
    host: &str,
    port: u16,
) -> Result<Vec<SocketAddr>, AuditExportDeliveryError> {
    let bare_host = strip_host_brackets(host);
    policy
        .validate_hostname(bare_host)
        .map_err(|e| AuditExportDeliveryError::permanent(e.to_string()))?;
    let ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        tokio::net::lookup_host((bare_host, port))
            .await
            .map(|addrs| addrs.map(|a| a.ip()).collect())
            .map_err(|e| {
                let message = if policy.opaque_errors {
                    "Target could not be reached.".to_string()
                } else {
                    format!("DNS lookup failed: {e}")
                };
                AuditExportDeliveryError::transient(message)
            })?
    };
    policy
        .validate_host_and_ips(bare_host, &ips)
        .map_err(|e| AuditExportDeliveryError::permanent(e.to_string()))?;
    Ok(ips
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect())
}

pub(super) fn udp_bind_addr(addrs: &[SocketAddr]) -> &'static str {
    if addrs.iter().all(SocketAddr::is_ipv6) {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    }
}

async fn deliver_syslog_batch(
    config: &Map<String, Value>,
    records: &[Value],
    ssrf_policy: &SsrfPolicy,
    now: DateTime<Utc>,
) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
    let host = cfg_str(config, "host").unwrap_or_default();
    let protocol = cfg_str(config, "protocol").unwrap_or("tls");
    let default_port: u16 = if protocol == "udp" { 514 } else { 6514 };
    let port: u16 = config
        .get("port")
        .and_then(|v| {
            v.as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u16>().ok()))
        })
        .filter(|&p| p > 0)
        .unwrap_or(default_port);
    let framing = cfg_str(config, "framing").unwrap_or("octet-counting");
    let addr = format!("{host}:{port}");

    let pinned_addrs = resolve_syslog_addrs(ssrf_policy, host, port).await?;

    if protocol == "udp" {
        let max_size = config
            .get("maxMessageSize")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(AUDIT_LOG_EXPORT_MIN_SYSLOG_UDP_MAX_BYTES, 65507))
            .unwrap_or(AUDIT_LOG_EXPORT_DEFAULT_SYSLOG_UDP_MAX_BYTES);
        let socket = UdpSocket::bind(udp_bind_addr(&pinned_addrs))
            .await
            .map_err(transient_err)?;
        socket
            .connect(pinned_addrs.as_slice())
            .await
            .map_err(transient_err)?;
        for rec in records {
            let msg = fit_syslog_udp_message("oneuptime", rec, now, max_size);
            socket.send(msg.as_bytes()).await.map_err(transient_err)?;
        }
        return Ok(AuditExportDeliveryReceipt {
            location: format!("udp://{addr}"),
            message: format!("Sent {} syslog datagram(s) to udp://{addr}.", records.len()),
        });
    }

    let mut tcp_stream = tokio::time::timeout(
        Duration::from_secs(15),
        TcpStream::connect(pinned_addrs.as_slice()),
    )
    .await
    .map_err(transient_err)?
    .map_err(transient_err)?;

    if protocol == "tls" {
        let connector = build_syslog_tls_connector(cfg_str(config, "caCertificate"))?;
        let server_name = syslog_server_name(host)?;
        let mut tls_stream = tokio::time::timeout(
            Duration::from_secs(15),
            connector.connect(server_name, tcp_stream),
        )
        .await
        .map_err(transient_err)?
        .map_err(classify_syslog_tls_error)?;
        write_syslog_frames(&mut tls_stream, records, framing, now).await?;
        return Ok(AuditExportDeliveryReceipt {
            location: format!("syslog+tls://{addr}"),
            message: format!(
                "Sent {} syslog message(s) to syslog+tls://{addr}.",
                records.len()
            ),
        });
    }

    write_syslog_frames(&mut tcp_stream, records, framing, now).await?;

    Ok(AuditExportDeliveryReceipt {
        location: format!("tcp://{addr}"),
        message: format!("Sent {} syslog message(s) to tcp://{addr}.", records.len()),
    })
}
