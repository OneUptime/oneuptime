//! What every destination of an audit log export shares (Node's `Destinations/Types.ts` and
//! `DestinationHttp.ts`): its settings, which addresses it may reach, one request to it, and what
//! a delivery that did not happen says. The destinations are beside this: [`super::webhook`],
//! [`super::object_storage`] and [`super::syslog`].

use super::record::AuditExportRecord;
use crate::backup_engine::cfg_str;
use crate::backup_storage::headers_of;
use crate::pg_governance::audit_export_destination;
use aws_lc_rs::hmac;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use ou_ai::llm_connections::error::redact;
use ou_domain_platform::security_event_forward::send::DestinationAnswer;
use ou_http_kit::aws_sigv4::{compute_aws_sigv4, AwsCanonicalSignInput};
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::tls::is_certificate_pem;
use ou_http_kit::{
    AllowlistEntry, CertificateCheck, PinnedRequest, RetryConfig, SsrfPolicy, TlsOptions,
};
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::HeaderMap;
use reqwest::Method;
use serde_json::{Map, Value};
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

/// How long one upload or one batch may take before it counts as unanswered.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The most of an answer that is read.
const MAX_ANSWER_BYTES: usize = 10 * 1024 * 1024;

/// Exponential retry backoff in minutes (`1, 2, 4, 8, 16, 32, 60`).
pub(crate) fn export_backoff_minutes(consecutive_failures: i32) -> i64 {
    let n = consecutive_failures.max(1) as u32;
    if n > 7 {
        return 60;
    }
    (1i64 << (n - 1)).min(60)
}

/// Where a delivery went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuditExportDeliveryReceipt {
    /// In words a person reads: `s3://bucket/key`.
    pub(crate) location: String,
    /// Whether nothing says that it arrived: a datagram that is lost is lost without a word.
    pub(crate) is_unconfirmed: bool,
}

impl AuditExportDeliveryReceipt {
    pub(super) fn at(location: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            is_unconfirmed: false,
        }
    }
}

/// A delivery that did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuditExportDeliveryError {
    /// What is wrong and what to change, never with a secret in it.
    pub(crate) message: String,
    /// Whether trying again soon can help, rather than changing a setting.
    pub(crate) retryable: bool,
}

impl AuditExportDeliveryError {
    pub(super) fn permanent(message: impl fmt::Display) -> Self {
        Self {
            message: message.to_string(),
            retryable: false,
        }
    }

    pub(super) fn transient(message: impl fmt::Display) -> Self {
        Self {
            message: message.to_string(),
            retryable: true,
        }
    }
}

/// A destination of an export, as its settings name it.
pub(crate) struct AuditExportDestination<'a> {
    /// `webhook`, `syslog`, `s3`, `s3-compatible`, `google-cloud-storage` or `azure-blob-storage`.
    pub(crate) destination_type: &'a str,
    /// Its settings.
    pub(crate) config: &'a Map<String, Value>,
    /// Its credentials, decrypted.
    pub(crate) secrets: &'a Map<String, Value>,
    /// Which addresses it may be at.
    pub(crate) ssrf_policy: SsrfPolicy,
    /// This installation's host, which a syslog message names as its origin.
    pub(crate) host: String,
    /// How requests name OneUptime.
    pub(crate) user_agent: String,
}

/// Never prints a credential.
impl fmt::Debug for AuditExportDestination<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditExportDestination")
            .field("destination_type", &self.destination_type)
            .finish_non_exhaustive()
    }
}

/// One request to a destination.
pub(super) struct Request<'a> {
    pub(super) method: Method,
    pub(super) url: Url,
    pub(super) headers: HeaderMap,
    pub(super) body: Bytes,
    /// Who is asked, as a sentence names it.
    pub(super) service: &'a str,
    /// What to check when there is no answer at all, after a space.
    pub(super) hint: &'a str,
}

impl AuditExportDestination<'_> {
    /// Sends `records`, one batch, once. A test is written where it is easy to find.
    pub(crate) async fn deliver(
        &self,
        records: &[AuditExportRecord],
        is_test: bool,
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        validate_export_destination(self.destination_type, self.config, self.secrets)?;
        let Some(first) = records.first() else {
            return Err(AuditExportDeliveryError::permanent(
                "Refusing to deliver an empty audit log export batch.",
            ));
        };
        match self.destination_type {
            "webhook" => self.post_to_webhook(first.id(), records).await,
            "syslog" => self.send_syslog(records).await,
            _ => self.write_file(first, records, is_test).await,
        }
    }

    /// Sends a batch, again where trying again can help: after `wait`, then after four times as
    /// long.
    pub(crate) async fn deliver_with_retries(
        &self,
        records: &[AuditExportRecord],
        wait: Duration,
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        for wait in [wait, wait * 4] {
            match self.deliver(records, false).await {
                Err(error) if error.retryable => tokio::time::sleep(wait).outside().await,
                delivered => return delivered,
            }
        }
        self.deliver(records, false).await
    }

    /// What a person reads when their test arrived, and where to look for it.
    pub(crate) fn told_of_test(&self, receipt: &AuditExportDeliveryReceipt) -> String {
        let at = &receipt.location;
        let (.., is_stream) = audit_export_destination(self.destination_type);
        if !is_stream {
            return format!("A test file was written to {at}. Real entries are written next to it, in folders by date.");
        }
        let sent = format!("A test entry was sent to {at}. Its action is Test.");
        if receipt.is_unconfirmed {
            return format!("{sent} UDP does not confirm delivery, so check that it arrived.");
        }
        sent
    }

    /// `message` without the export's credentials, or `other` secrets.
    pub(super) fn redacted(&self, message: &str, other: &[&str]) -> String {
        let own = self.secrets.values().filter_map(Value::as_str);
        let secrets = own.chain(other.iter().copied());
        // A SAS token is in the address without the question mark it may be pasted with.
        let secrets = secrets.map(|secret| secret.trim().trim_start_matches('?').to_string());
        redact(message, &secrets.collect::<Vec<_>>())
    }

    /// The failure of a delivery that the service answered `answer` to.
    pub(super) fn refused(
        &self,
        answer: &DestinationAnswer,
        message: &str,
        other: &[&str],
    ) -> AuditExportDeliveryError {
        AuditExportDeliveryError {
            message: self.redacted(message, other),
            retryable: matches!(answer.status, 408 | 429 | 500..),
        }
    }

    /// The addresses of `host` that a connection may be made to (Node's `assertHostnameAllowed`):
    /// those the policy allows, all of them or none.
    pub(super) async fn allowed_addresses(
        &self,
        host: &str,
    ) -> Result<Vec<IpAddr>, AuditExportDeliveryError> {
        let policy = &self.ssrf_policy;
        let title = audit_export_destination(self.destination_type).0;
        let bare = without_brackets(host);
        let is_named = (policy.allowlist.iter()).any(|entry| entry.matches_host(bare));
        let refusal = |ip: IpAddr| {
            let is_allowed = is_named || policy.allowlist.iter().any(|entry| entry.matches_ip(ip));
            let blocked = check_address(ip, !policy.allow_private_networks);
            blocked.filter(|_| !is_allowed).map(|it| it.reason)
        };
        if let Some(ip) = ip_literal(bare) {
            return match refusal(ip) {
                None => Ok(vec![ip]),
                Some(reason) => Err(AuditExportDeliveryError::permanent(format!(
                    "{title} host {bare} is not allowed: {reason}."
                ))),
            };
        }
        // Who does not run the network around OneUptime does not learn which names it has.
        let is_told = policy.allow_private_networks && !policy.opaque_errors;
        let unreachable = |why: String| {
            AuditExportDeliveryError::transient(if is_told {
                why
            } else {
                format!("{title} host {bare} could not be reached.")
            })
        };
        let title_inside = title.to_lowercase();
        let found = tokio::net::lookup_host((bare, 0)).outside().await;
        let found = found.map_err(|error| {
            unreachable(format!(
                "Could not resolve {title_inside} host {bare}: {error}"
            ))
        })?;
        let addresses: Vec<IpAddr> = found.map(|address| address.ip()).collect();
        let mut refused = addresses.iter().filter_map(|ip| Some((ip, refusal(*ip)?)));
        if let Some((ip, reason)) = refused.next() {
            let why =
                format!("{title} host {bare} resolves to {ip}, which is not allowed: {reason}.");
            return Err(AuditExportDeliveryError {
                retryable: !is_told,
                ..unreachable(why)
            });
        }
        Ok(addresses)
    }

    /// The answer to one request, whatever its status; an error only where there was none. The
    /// request goes through the outbound proxy where there is one, and to no address that was not
    /// checked. No redirect is followed.
    pub(super) async fn ask(
        &self,
        request: Request<'_>,
    ) -> Result<DestinationAnswer, AuditExportDeliveryError> {
        let Request {
            method,
            url,
            headers,
            body,
            service,
            hint,
        } = request;
        let host = url.host_str().unwrap_or_default();
        let resolved_ips = self.allowed_addresses(host).await?;
        let own = headers_of([("user-agent", self.user_agent.as_str())]);
        let mut all = own.map_err(AuditExportDeliveryError::permanent)?;
        all.extend(headers);
        // The host was checked in the words of an export, by where its name leads.
        let mut policy = self.ssrf_policy.clone();
        (policy.allowlist).extend(AllowlistEntry::parse(without_brackets(host)));
        let once = RetryConfig {
            max_attempts: 1,
            request_timeout: REQUEST_TIMEOUT,
            max_response_bytes: MAX_ANSWER_BYTES,
            ..RetryConfig::default()
        };
        let sent = PinnedRequest {
            method,
            url: url.as_str(),
            resolved_ips,
            headers: all,
            body: Some(body),
            certificate_check: CertificateCheck::of_process(),
            tls_options: TlsOptions::default(),
        }
        .send(&policy, &once);
        match sent.await {
            Ok(answer) => Ok(DestinationAnswer {
                status: answer.status.as_u16(),
                body: String::from_utf8_lossy(&answer.body).into_owned(),
            }),
            Err(error) => {
                // What names the whole address names the token in it too.
                let why = error.to_string().replace(&format!(" for url ({url})"), "");
                let why = why.trim().trim_end_matches('.');
                let message =
                    format!("Could not reach {service}: {why}.{hint} It is retried automatically.");
                Err(AuditExportDeliveryError::transient(
                    self.redacted(&message, &[]),
                ))
            }
        }
    }
}

/// `[::1]` as `::1`.
pub(super) fn without_brackets(host: &str) -> &str {
    let inside = host.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
    inside.unwrap_or(host)
}

/// Validates required configuration & secret fields for an audit log export destination.
fn validate_export_destination(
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
            if cfg_str(secrets, "serviceAccountJson").is_none() {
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

pub(super) fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> Vec<u8> {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().to_vec()
}

/// Whose request to an S3 API it is, and where.
#[derive(Clone, Copy)]
pub(crate) struct S3SigningKey<'a> {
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
pub(crate) struct S3Request<'a> {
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
    /// `x-amz-content-sha256` and `Authorization`, delegated to the shared
    /// `ou_http_kit::aws_sigv4::compute_aws_sigv4` signer.
    pub(crate) fn sign(
        &self,
        request: &S3Request<'_>,
        now: DateTime<Utc>,
    ) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(request.headers.len() + 1);
        headers.push(("x-amz-content-sha256", request.payload_sha256));
        headers.extend_from_slice(request.headers);
        let sig = compute_aws_sigv4(&AwsCanonicalSignInput {
            method: request.method,
            host: request.host,
            canonical_uri: request.path,
            canonical_query: request.query,
            headers: &headers,
            payload_sha256: request.payload_sha256,
            access_key_id: self.access_key_id,
            secret_access_key: self.secret_access_key,
            session_token: None,
            region: self.region,
            service: "s3",
            now,
        });
        vec![
            ("x-amz-date".to_string(), sig.amz_date),
            (
                "x-amz-content-sha256".to_string(),
                request.payload_sha256.to_string(),
            ),
            ("Authorization".to_string(), sig.authorization),
        ]
    }
}

/// Resolves the Azure Blob Storage host for `account_name` and `cloud` (`public`/`usgov`/`china`).
pub(crate) fn azure_blob_host(account_name: &str, cloud: Option<&str>) -> String {
    let suffix = match cloud.unwrap_or("public") {
        "usgov" => "blob.core.usgovcloudapi.net",
        "china" => "blob.core.chinacloudapi.cn",
        _ => "blob.core.windows.net",
    };
    format!("{account_name}.{suffix}")
}

/// Builds an Azure Storage SharedKey authorization header for `PUT` Block Blob / `GET` / `DELETE`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sign_azure_shared_key(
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
pub(crate) fn encode_uri_path(path: &str) -> String {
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
pub(crate) fn encode_uri_component(value: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::super::testing::{failure, node, records_of, Export, Service, TestResult};
    use super::*;
    use crate::pg_governance::PgGovernanceStore;
    use ou_config::EnvSource;
    use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
    use serde_json::json;
    use std::time::Instant;

    /// An export that misses what its destination needs is refused before anything is sent.
    #[test]
    fn what_a_destination_needs_is_asked_for() -> TestResult {
        let azure = json!({ "accountName": "a", "container": "c" });
        let azure_key =
            json!({ "accountName": "a", "container": "c", "authentication": "access-key" });
        for (kind, config, secrets) in [
            ("webhook", json!({}), json!({})),
            ("webhook", json!({ "url": "ftp://example.com" }), json!({})),
            ("webhook", json!({ "url": "not a url" }), json!({})),
            ("s3", json!({}), json!({ "secretAccessKey": "s" })),
            ("s3", json!({ "bucket": "b" }), json!({})),
            ("s3-compatible", json!({ "bucket": "b" }), json!({})),
            ("azure-blob-storage", json!({}), json!({})),
            ("azure-blob-storage", azure.clone(), json!({})),
            ("azure-blob-storage", azure_key.clone(), json!({})),
            ("google-cloud-storage", json!({}), json!({})),
            ("google-cloud-storage", json!({ "bucket": "b" }), json!({})),
            ("syslog", json!({}), json!({})),
            (
                "syslog",
                json!({ "host": "h", "protocol": "icmp" }),
                json!({}),
            ),
            (
                "syslog",
                json!({ "host": "h", "caCertificate": "none" }),
                json!({}),
            ),
            ("carrier-pigeon", json!({}), json!({})),
        ] {
            let export = Export::new(kind, config, secrets);
            let checked = validate_export_destination(kind, &export.config, &export.secrets);
            assert!(checked.is_err_and(|error| !error.retryable), "{kind}");
        }
        let account = json!({ "serviceAccountJson": "{}" });
        let ca = rcgen::generate_simple_self_signed(["siem.example.com".to_string()])?;
        for (kind, config, secrets) in [
            (
                "webhook",
                json!({ "url": "https://example.com" }),
                json!({}),
            ),
            ("azure-blob-storage", azure, json!({ "sasToken": "s" })),
            (
                "azure-blob-storage",
                azure_key,
                json!({ "accountKey": "k" }),
            ),
            ("google-cloud-storage", json!({ "bucket": "b" }), account),
            ("syslog", json!({ "host": "h" }), json!({})),
            (
                "syslog",
                json!({ "host": "h", "caCertificate": ca.cert.pem() }),
                json!({}),
            ),
        ] {
            let export = Export::new(kind, config, secrets);
            let checked = validate_export_destination(kind, &export.config, &export.secrets);
            assert_eq!(checked, Ok(()), "{kind}");
        }
        Ok(())
    }

    #[test]
    fn a_failing_export_is_tried_again_later_and_later() {
        for (failures, minutes) in [(0, 1), (1, 1), (3, 4), (7, 60), (10, 60)] {
            assert_eq!(export_backoff_minutes(failures), minutes);
        }
    }

    #[test]
    fn nothing_secret_is_printed() {
        let key = S3SigningKey {
            region: "eu-west-1",
            access_key_id: "AKIATEST",
            secret_access_key: "the-secret-key",
        };
        let printed = format!("{key:?}");
        assert!(printed.contains("eu-west-1"), "{printed}");
        assert!(!printed.contains("the-secret-key"), "{printed}");
        let export = Export::new("webhook", json!({}), json!({ "headerValue": "secret" }));
        let printed = format!("{:?}", export.destination());
        assert!(printed.contains("webhook") && !printed.contains("secret"));
    }

    #[test]
    fn azure_is_asked_in_the_cloud_of_the_account() {
        for (cloud, host) in [
            (None, "acme.blob.core.windows.net"),
            (Some("public"), "acme.blob.core.windows.net"),
            (Some("usgov"), "acme.blob.core.usgovcloudapi.net"),
            (Some("china"), "acme.blob.core.chinacloudapi.cn"),
        ] {
            assert_eq!(azure_blob_host("acme", cloud), host);
        }
        assert!(sign_azure_shared_key("PUT", "acme", "not!b64", "/a", None, "", &[]).is_err());
        assert_eq!(encode_uri_path("a/b c"), "a/b%20c");
        assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");
    }

    /// A batch that a service was too busy for is sent three times, with longer waits between.
    /// One that it refused is not sent again: somebody has to change something first.
    #[tokio::test]
    async fn a_batch_is_sent_again_where_that_can_help() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let service = Service::start().await?;
        let export = Export::new("webhook", json!({ "url": service.url }), json!({}));
        let destination = export.destination();
        let wait = Duration::from_millis(20);
        for (answers, times, waited, is_sent) in [
            (vec![200], 1, Duration::ZERO, true),
            (vec![503, 200], 2, wait, true),
            (vec![429, 408, 200], 3, wait * 5, true),
            (vec![500, 500, 500], 3, wait * 5, false),
            (vec![500, 401], 2, wait, false),
            (vec![401], 1, Duration::ZERO, false),
        ] {
            for status in &answers {
                service.answer(*status, "");
            }
            let start = Instant::now();
            let sent = destination.deliver_with_retries(&records, wait).await;
            assert_eq!(sent.is_ok(), is_sent, "{answers:?}: {sent:?}");
            assert!(start.elapsed() >= waited, "{answers:?}");
            assert_eq!(service.take_asked().len(), times, "{answers:?}");
        }
        let nothing = failure(destination.deliver(&[], false).await)?;
        let words = "Refusing to deliver an empty audit log export batch.";
        assert_eq!(
            (nothing.message.as_str(), nothing.retryable),
            (words, false)
        );
        Ok(())
    }

    /// Nothing is sent to an address inside OneUptime's own network, by whatever name it goes.
    /// Whoever does not run that network is not told which names lead there.
    #[tokio::test]
    async fn an_address_that_may_not_be_reached_is_not() -> TestResult {
        let mut export = Export::new("syslog", json!({ "host": "h" }), json!({}));
        let allowed = export.destination().allowed_addresses("[::1]").await;
        let own: IpAddr = "::1".parse()?;
        assert_eq!(allowed, Ok(vec![own]));
        let allowed = export.destination().allowed_addresses("localhost").await;
        assert!(allowed.is_ok_and(|found| found.iter().all(IpAddr::is_loopback)));

        let blocks = [("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")];
        for (settings, is_billed, is_told) in [
            (&blocks[..0], true, false),
            (&blocks[..], false, false),
            (&blocks[..0], false, true),
        ] {
            export.policy = PgGovernanceStore::audit_export_ssrf_policy_from_env(
                &EnvSource::from_pairs(settings.iter().copied()),
                is_billed,
            );
            let destination = export.destination();
            for host in ["127.0.0.1", "[::1]", "169.254.169.254"] {
                let refused = failure(destination.allowed_addresses(host).await)?;
                let bare = without_brackets(host);
                let starts = format!("Syslog host {bare} is not allowed: ");
                assert!(refused.message.starts_with(&starts), "{refused:?}");
                assert!(!refused.retryable, "{refused:?}");
            }
            let inside = failure(destination.allowed_addresses("localhost").await)?;
            let unknown = failure(destination.allowed_addresses("nowhere.invalid").await)?;
            assert!(unknown.retryable, "{unknown:?}");
            if is_told {
                let starts = "Syslog host localhost resolves to ";
                assert!(inside.message.starts_with(starts), "{inside:?}");
                assert!(inside.message.contains(", which is not allowed: "));
                assert!(!inside.retryable, "{inside:?}");
                let starts = "Could not resolve syslog host nowhere.invalid: ";
                assert!(unknown.message.starts_with(starts), "{unknown:?}");
            } else {
                assert_eq!(
                    inside.message,
                    "Syslog host localhost could not be reached."
                );
                assert!(inside.retryable, "{inside:?}");
                let words = "Syslog host nowhere.invalid could not be reached.";
                assert_eq!(unknown.message, words);
            }
        }
        Ok(())
    }

    /// Where nobody answers, that is said with what to check, and without what is secret in the
    /// address.
    #[tokio::test]
    async fn no_answer_is_told_with_what_to_check() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let at = closed.local_addr()?;
        drop(closed);
        let url = format!("http://{at}/audit?token=credential-of-the-hook");
        let secrets = json!({ "headerValue": "credential-of-the-hook" });
        let export = Export::new("webhook", json!({ "url": url }), secrets);
        let away = failure(export.destination().deliver(&records, false).await)?;
        assert!(away.retryable, "{away:?}");
        let (starts, ends) = (
            "Could not reach the webhook endpoint: ",
            ". Check the URL. It is retried automatically.",
        );
        assert!(away.message.starts_with(starts), "{away:?}");
        assert!(away.message.ends_with(ends), "{away:?}");
        assert!(!away.message.contains("credential-of-the-hook"), "{away:?}");

        // One that may not be asked at all is a setting to change.
        let export = Export::new("webhook", json!({ "url": "http://10.0.0.1/" }), json!({}));
        let refused = failure(export.destination().deliver(&records, false).await)?;
        let starts = "Webhook host 10.0.0.1 is not allowed: ";
        assert!(refused.message.starts_with(starts), "{refused:?}");
        assert!(!refused.retryable, "{refused:?}");
        Ok(())
    }

    /// A batch goes through the outbound proxy, and to a host in `NO_PROXY` directly. What the
    /// proxy refused is told as that (#17553).
    #[tokio::test]
    async fn a_batch_is_sent_through_the_outbound_proxy() -> Result<(), TestError> {
        if is_behind_a_proxy() {
            let records = records_of(&node()?["rows"], 3);
            let to = |url: &str| Export::new("webhook", json!({ "url": url }), json!({}));
            let away = to("https://93.184.216.34/audit");
            let refused = failure(away.destination().deliver(&records, false).await)?;
            assert_eq!(refused.message, "Could not reach the webhook endpoint: HTTP request failed: The outbound proxy did not open a connection to 93.184.216.34:443: it answered 502 Bad Gateway. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host. Check the URL. It is retried automatically.");
            let near = Service::start().await?;
            for url in ["http://93.184.216.34/audit", near.url.as_str()] {
                let export = to(url);
                let sent = export.destination().deliver(&records, false).await;
                sent.map_err(|error| error.message)?;
            }
            assert_eq!(near.take_asked().len(), 1);
            return Ok(());
        }
        let test = "audit_export::delivery::tests::a_batch_is_sent_through_the_outbound_proxy";
        let asked = run_behind_a_proxy(test, "127.0.0.1").await?;
        let expected = [
            "CONNECT 93.184.216.34:443",
            "POST http://93.184.216.34/audit",
        ];
        assert_eq!(asked, expected);
        Ok(())
    }

    /// After a test somebody knows where to look for it, and whether it has to be looked for.
    #[test]
    fn a_test_says_where_it_went() {
        let mut receipt = AuditExportDeliveryReceipt::at("s3://acme/a.gz");
        let told = |kind: &str, receipt: &AuditExportDeliveryReceipt| {
            let export = Export::new(kind, json!({}), json!({}));
            export.destination().told_of_test(receipt)
        };
        assert_eq!(told("s3", &receipt), "A test file was written to s3://acme/a.gz. Real entries are written next to it, in folders by date.");
        receipt.location = "syslog+tls://siem.example.com:6514".to_string();
        let sent =
            "A test entry was sent to syslog+tls://siem.example.com:6514. Its action is Test.";
        assert_eq!(told("syslog", &receipt), sent);
        receipt.is_unconfirmed = true;
        assert_eq!(
            told("syslog", &receipt),
            format!("{sent} UDP does not confirm delivery, so check that it arrived.")
        );
    }
}
