//! Outbound HTTP client self-metrics (`http.client.request.count` and
//! `http.client.request.duration`, Node's `TraceContextPropagation.recordHttpClientMetrics`,
//! #14608).
//!
//! Callers with a `reqwest::RequestBuilder` can replace `.send().await` with
//! `.send_measured().await` (or `.send_measured_as(ClientTarget::Internal).await`) via
//! [`MeasuredRequestExt`]. Requests sent through [`crate::send_pinned_request`],
//! [`crate::PinnedRequest`], [`crate::GuardedClient`], and [`crate::cluster_key`] are measured
//! automatically.

use std::collections::BTreeSet;
use std::future::Future;
use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ou_runtime::app_metrics::http::{self, ClientTarget};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::RwLock;
use url::Url;

/// Environment variables whose URLs point at OneUptime's own processes
/// (`TraceContextPropagation.INTERNAL_URL_ENV_VARIABLES`).
pub const INTERNAL_URL_ENV_VARS: [&str; 3] =
    ["ONEUPTIME_URL", "PROBE_INGEST_URL", "TELEMETRY_WRITER_URL"];

/// Environment variables holding bare OneUptime hostnames
/// (`TraceContextPropagation.INTERNAL_HOSTNAME_ENV_VARIABLES`).
pub const INTERNAL_HOSTNAME_ENV_VARS: [&str; 3] =
    ["HOST", "SERVER_APP_HOSTNAME", "SERVER_HOME_HOSTNAME"];

/// Client library tag recorded on `http.client.library` for Rust `reqwest` calls.
pub const CLIENT_LIBRARY: &str = "reqwest";

fn internal_hosts_store() -> &'static RwLock<BTreeSet<String>> {
    static STORE: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(BTreeSet::new()))
}

fn normalize_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let host = if let Ok(url) = Url::parse(trimmed) {
        url.host_str().map(str::to_string)?
    } else if bare.parse::<IpAddr>().is_ok() {
        bare.to_string()
    } else {
        // Strip optional `:port` and `/path` from bare `host:port` values like `HOST`.
        let before_path = trimmed.split('/').next().unwrap_or(trimmed);
        let without_port = before_path
            .rsplit_once(':')
            .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()))
            .map_or(before_path, |(h, _)| h);
        without_port.to_string()
    };
    let normalized = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Resolves the set of non-loopback internal hosts from environment key-value pairs, matching
/// Node's `TraceContextPropagation.resolvePropagationHosts` (excluding `localhost` / loopback
/// because unset hostname defaults resolve to `localhost`).
pub fn resolve_internal_hosts<'a, I>(pairs: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut hosts = BTreeSet::new();
    for (key, value) in pairs {
        if INTERNAL_URL_ENV_VARS.contains(&key) || INTERNAL_HOSTNAME_ENV_VARS.contains(&key) {
            if let Some(host) = normalize_host(value) {
                if !is_loopback_host(&host) {
                    hosts.insert(host);
                }
            }
        }
    }
    hosts
}

/// Replaces the process-wide internal host set used to classify `http.client.target`.
pub fn configure_internal_hosts(hosts: BTreeSet<String>) {
    let mut cleaned = BTreeSet::new();
    for raw in hosts {
        if let Some(host) = normalize_host(&raw) {
            if !is_loopback_host(&host) {
                cleaned.insert(host);
            }
        }
    }
    *internal_hosts_store().write() = cleaned;
}

/// Configures the process-wide internal host set from the given `(key, value)` environment pairs.
pub fn configure_internal_hosts_from_pairs<'a, I>(pairs: I)
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    *internal_hosts_store().write() = resolve_internal_hosts(pairs);
}

/// Returns `true` if `url` targets one of OneUptime's own configured internal hosts.
pub fn is_internal_host(url: &str) -> bool {
    let Some(host) = normalize_host(url) else {
        return false;
    };
    internal_hosts_store().read().contains(&host)
}

/// Classifies `url` as [`ClientTarget::Internal`] or [`ClientTarget::External`].
pub fn classify_target(url: &str) -> ClientTarget {
    if is_internal_host(url) {
        ClientTarget::Internal
    } else {
        ClientTarget::External
    }
}

/// Records one outbound HTTP request against `url` in `http.client.request.count` and
/// `http.client.request.duration`.
pub fn record_request(method: &str, url: &str, status_code: u16, duration: Duration) {
    record_request_with_target(method, classify_target(url), status_code, duration);
}

/// Records one outbound HTTP request with an explicit `target`.
pub fn record_request_with_target(
    method: &str,
    target: ClientTarget,
    status_code: u16,
    duration: Duration,
) {
    http::record_client_request(method, status_code, target, CLIENT_LIBRARY, duration);
}

/// Extension trait on `reqwest::RequestBuilder` that sends the request and records
/// `http.client.request.count` and `http.client.request.duration`.
pub trait MeasuredRequestExt {
    /// Sends the request and records outbound HTTP client metrics, inferring `internal` vs
    /// `external` from the URL host.
    fn send_measured(
        self,
    ) -> impl Future<Output = Result<reqwest::Response, reqwest::Error>> + Send;

    /// Sends the request and records outbound HTTP client metrics with an explicit target.
    fn send_measured_as(
        self,
        target: ClientTarget,
    ) -> impl Future<Output = Result<reqwest::Response, reqwest::Error>> + Send;
}

impl MeasuredRequestExt for reqwest::RequestBuilder {
    async fn send_measured(self) -> Result<reqwest::Response, reqwest::Error> {
        let (client, built) = self.build_split();
        let request = built?;
        let method = request.method().as_str().to_string();
        let target = classify_target(request.url().as_str());
        let started = Instant::now();
        let result = client.execute(request).outside().await;
        let status = result.as_ref().map_or(0, |resp| resp.status().as_u16());
        record_request_with_target(&method, target, status, started.elapsed());
        result
    }

    async fn send_measured_as(
        self,
        target: ClientTarget,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let (client, built) = self.build_split();
        let request = built?;
        let method = request.method().as_str().to_string();
        let started = Instant::now();
        let result = client.execute(request).outside().await;
        let status = result.as_ref().map_or(0, |resp| resp.status().as_u16());
        record_request_with_target(&method, target, status, started.elapsed());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, routing::get, Router};
    use ou_runtime::app_metrics::http::{CLIENT_REQUEST_COUNT, CLIENT_REQUEST_DURATION};
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn resolves_internal_hosts_and_excludes_loopback() {
        let hosts = resolve_internal_hosts([
            ("ONEUPTIME_URL", "https://status.example.com/app"),
            ("TELEMETRY_WRITER_URL", "http://telemetry-writer:3000"),
            ("HOST", "localhost:3000"),
            ("SERVER_APP_HOSTNAME", "app.oneuptime.svc.cluster.local"),
            ("SERVER_HOME_HOSTNAME", "127.0.0.1"),
            ("UNRELATED", "https://ignored.example.com"),
        ]);
        assert!(hosts.contains("status.example.com"));
        assert!(hosts.contains("telemetry-writer"));
        assert!(hosts.contains("app.oneuptime.svc.cluster.local"));
        assert!(!hosts.contains("localhost"));
        assert!(!hosts.contains("127.0.0.1"));
        assert!(!hosts.contains("ignored.example.com"));

        assert_eq!(normalize_host("   "), None);
        assert_eq!(
            normalize_host("[2001:db8::1]"),
            Some("2001:db8::1".to_string())
        );
        assert!(is_loopback_host("api.localhost"));
        assert!(!is_internal_host("   "));

        let mut custom = BTreeSet::new();
        custom.insert("https://internal.svc.local:8443/health".to_string());
        custom.insert("localhost".to_string());
        configure_internal_hosts(custom);
        assert_eq!(
            classify_target("https://internal.svc.local/api"),
            ClientTarget::Internal
        );
        assert_eq!(
            classify_target("https://outside.example.com/api"),
            ClientTarget::External
        );

        configure_internal_hosts_from_pairs([
            ("ONEUPTIME_URL", "https://oneuptime.internal"),
            ("HOST", "127.0.0.1"),
        ]);
        assert!(is_internal_host("https://oneuptime.internal/status"));
        assert!(!is_internal_host("https://internal.svc.local/api"));
        configure_internal_hosts(BTreeSet::new());
    }

    #[tokio::test]
    async fn send_measured_records_success_status_and_transport_error() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let app = Router::new()
                .route("/ok", get(|| async { StatusCode::CREATED }))
                .route("/fail", get(|| async { StatusCode::BAD_GATEWAY }));
            let _ = axum::serve(listener, app).await;
        });

        let client = crate::trusting_process_roots(reqwest::Client::builder()).build()?;
        let created_before = CLIENT_REQUEST_COUNT.sum_of(&[
            ("http.request.method", "GET"),
            ("http.response.status_code", "201"),
            ("http.response.status_class", "2xx"),
            ("http.client.target", "external"),
            ("http.client.library", "reqwest"),
        ]);
        let internal_502_before = CLIENT_REQUEST_COUNT.sum_of(&[
            ("http.request.method", "GET"),
            ("http.response.status_code", "502"),
            ("http.response.status_class", "5xx"),
            ("http.client.target", "internal"),
            ("http.client.library", "reqwest"),
        ]);
        let duration_before = CLIENT_REQUEST_DURATION.count_of(&[
            ("http.request.method", "GET"),
            ("http.response.status_class", "2xx"),
            ("http.client.target", "external"),
            ("http.client.library", "reqwest"),
        ]);

        let resp = client
            .get(format!("http://{addr}/ok"))
            .send_measured()
            .await?;
        assert_eq!(resp.status(), StatusCode::CREATED);

        let resp_err = client
            .get(format!("http://{addr}/fail"))
            .send_measured_as(ClientTarget::Internal)
            .await?;
        assert_eq!(resp_err.status(), StatusCode::BAD_GATEWAY);

        assert_eq!(
            CLIENT_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "GET"),
                ("http.response.status_code", "201"),
                ("http.response.status_class", "2xx"),
                ("http.client.target", "external"),
                ("http.client.library", "reqwest"),
            ]) - created_before,
            1.0
        );
        assert_eq!(
            CLIENT_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "GET"),
                ("http.response.status_code", "502"),
                ("http.response.status_class", "5xx"),
                ("http.client.target", "internal"),
                ("http.client.library", "reqwest"),
            ]) - internal_502_before,
            1.0
        );
        assert!(
            CLIENT_REQUEST_DURATION.count_of(&[
                ("http.request.method", "GET"),
                ("http.response.status_class", "2xx"),
                ("http.client.target", "external"),
                ("http.client.library", "reqwest"),
            ]) > duration_before
        );

        server.abort();
        Ok(())
    }
}
