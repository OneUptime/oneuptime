//! Single centralized module for presenting OneUptime's internal cluster key
//! on service-to-service HTTP POST requests (Rust parity with
//! `packages/Common/Server/Middleware/ClusterKeyAuthorization.ts` and
//! `EnvironmentConfig.isShippedSecretValue`).
//!
//! Security invariants enforced here (and verified by `ClusterKeyGuard.test.ts`):
//! 1. Only this module in `rust/` constructs the cluster-key HTTP request header.
//! 2. Shipped/placeholder secrets (`""`, `"secret"`, `"*please-change-this*"`) are refused.
//! 3. The key is URI-encoded identically to JS `encodeURIComponent` before transmission.
//! 4. HTTP redirects are disabled (`reqwest::redirect::Policy::none()`) so a redirect
//!    can never carry the cluster-key header to another host.

use crate::connect::connecting_within;
use crate::metrics::MeasuredRequestExt;
use crate::tls::trusting_process_roots;
use ou_runtime::app_metrics::http::ClientTarget;
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;

/// HTTP header carrying the cluster key between OneUptime's own internal services.
pub const CLUSTER_KEY_HEADER: &str = "clusterkey";

/// Legacy fallback secret value shipped in older configurations.
pub const SHIPPED_SECRET_FALLBACK: &str = "secret";

/// Substring present in every placeholder secret shipped in `config.example.env`.
pub const SHIPPED_SECRET_PLACEHOLDER_MARK: &str = "please-change-this";

/// Errors returned when presenting the cluster key on an internal request.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ClusterKeyError {
    /// Configured key is empty, `"secret"`, or a `please-change-this` placeholder.
    #[error(
        "refused to send shipped or empty cluster key; set ONEUPTIME_SECRET to a unique random value"
    )]
    ShippedOrEmpty,
    /// HTTP client construction or network transport error.
    #[error("internal cluster-key request failed: {0}")]
    Transport(String),
    /// Upstream internal service returned a non-2xx HTTP status (including 3xx redirects).
    #[error("notification service status {0}")]
    UpstreamStatus(u16),
}

/// Returns `true` when `value` is unset, blank, `"secret"`, or contains
/// `"please-change-this"` (exact parity with `EnvironmentConfig.isShippedSecretValue`).
pub fn is_shipped_secret_value(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return true;
    };
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed == SHIPPED_SECRET_FALLBACK
        || trimmed.contains(SHIPPED_SECRET_PLACEHOLDER_MARK)
}

/// URI-encodes `raw_key` with exact ECMAScript `encodeURIComponent` semantics,
/// refusing shipped or blank values first.
pub fn encode_cluster_key_header_value(raw_key: &str) -> Result<String, ClusterKeyError> {
    if is_shipped_secret_value(Some(raw_key)) {
        return Err(ClusterKeyError::ShippedOrEmpty);
    }
    Ok(encode_uri_component(raw_key))
}

fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unescaped = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unescaped {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[(byte >> 4) as usize]));
            out.push(char::from(HEX[(byte & 0x0F) as usize]));
        }
    }
    out
}

fn map_transport(err: reqwest::Error) -> ClusterKeyError {
    ClusterKeyError::Transport(err.to_string())
}

/// Sends a single JSON `POST` to an internal OneUptime service endpoint, attaching
/// the URI-encoded cluster key when provided, refusing redirects (`Policy::none()`),
/// and bypassing outbound environment proxies (`.no_proxy()`).
pub async fn post_internal_with_cluster_key(
    endpoint: &str,
    cluster_key: Option<&str>,
    payload: &Value,
    timeout: Duration,
) -> Result<(), ClusterKeyError> {
    let encoded_key = match cluster_key {
        Some(raw) => Some(encode_cluster_key_header_value(raw)?),
        None => None,
    };

    let client = trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .build()
        .map_err(map_transport)?;

    let mut req = client.post(endpoint).json(payload);
    if let Some(encoded) = encoded_key {
        req = req.header(CLUSTER_KEY_HEADER, encoded);
    }

    let resp = req
        .send_measured_as(ClientTarget::Internal)
        .await
        .map_err(map_transport)?;

    if resp.status().is_success() {
        Ok(())
    } else {
        Err(ClusterKeyError::UpstreamStatus(resp.status().as_u16()))
    }
}

/// A client of one internal OneUptime service that takes the cluster key, for
/// a caller that posts to it all the time (the telemetry writers,
/// `TELEMETRY_WRITER_URL`): one pool of connections, every request with the
/// URI-encoded key, redirects refused, and never through an outbound proxy,
/// which does not reach the install's own services.
#[derive(Clone)]
pub struct InternalServiceClient {
    client: reqwest::Client,
    encoded_key: String,
}

impl std::fmt::Debug for InternalServiceClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InternalServiceClient")
            .finish_non_exhaustive()
    }
}

impl InternalServiceClient {
    /// A client that presents `cluster_key`, refused when it is blank or
    /// shipped, and waits `timeout` for each answer.
    pub fn new(cluster_key: &str, timeout: Duration) -> Result<Self, ClusterKeyError> {
        let encoded_key = encode_cluster_key_header_value(cluster_key)?;
        let client = trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .build()
            .map_err(map_transport)?;
        Ok(Self {
            client,
            encoded_key,
        })
    }

    /// A `POST` to `endpoint`, with the key.
    pub fn post(&self, endpoint: &str) -> reqwest::RequestBuilder {
        self.client
            .post(endpoint)
            .header(CLUSTER_KEY_HEADER, &self.encoded_key)
    }
}

/// Sends a single JSON `POST` with the URI-encoded cluster key to an internal
/// OneUptime service endpoint, refusing redirects (`Policy::none()`), bypassing
/// outbound environment proxies (`.no_proxy()`), and refusing shipped or blank
/// keys, and hands back its answer whatever its status, for the caller to read as
/// it comes: the ingress's certificates come one JSON object a line
/// (`POST /api/ingress/certificates`). `connect_timeout` bounds the connection,
/// `read_timeout` each wait for the answer's next bytes.
pub async fn post_internal_with_cluster_key_for_answer(
    endpoint: &str,
    cluster_key: &str,
    payload: &Value,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<reqwest::Response, ClusterKeyError> {
    let encoded_key = encode_cluster_key_header_value(cluster_key)?;
    let builder = trusting_process_roots(reqwest::Client::builder());
    let client = connecting_within(builder, connect_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .read_timeout(read_timeout)
        .build()
        .map_err(map_transport)?;
    client
        .post(endpoint)
        .json(payload)
        .header(CLUSTER_KEY_HEADER, encoded_key)
        .send_measured_as(ClientTarget::Internal)
        .await
        .map_err(map_transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::post, Router};
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn internal_service_client_and_streaming_post_send_encoded_cluster_key() -> TestResult {
        assert!(InternalServiceClient::new("", Duration::from_secs(2)).is_err());

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let app = Router::new().route(
                "/echo-key",
                post(|headers: HeaderMap| async move {
                    headers
                        .get(CLUSTER_KEY_HEADER)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string()
                }),
            );
            let _ = axum::serve(listener, app).await;
        });

        let secret = "real-secret+key/value=1234567890";
        let client = InternalServiceClient::new(secret, Duration::from_secs(5))?;
        let dbg = format!("{client:?}");
        assert!(dbg.contains("InternalServiceClient"));
        assert!(!dbg.contains(secret));

        let url = format!("http://{addr}/echo-key");
        let resp = client
            .post(&url)
            .json(&serde_json::json!({ "ok": true }))
            .send()
            .await?;
        assert!(resp.status().is_success());
        let expected_encoded = encode_cluster_key_header_value(secret)?;
        assert_eq!(resp.text().await?, expected_encoded);

        let streamed = post_internal_with_cluster_key_for_answer(
            &url,
            secret,
            &serde_json::json!({ "stream": 1 }),
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .await?;
        assert!(streamed.status().is_success());
        assert_eq!(streamed.text().await?, expected_encoded);

        server.abort();
        Ok(())
    }
}
