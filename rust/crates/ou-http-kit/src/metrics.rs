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
use ou_runtime::own_telemetry::CallSpan;
use parking_lot::RwLock;
use reqwest::header::HeaderValue;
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
        send_as(self, None).await
    }

    async fn send_measured_as(
        self,
        target: ClientTarget,
    ) -> Result<reqwest::Response, reqwest::Error> {
        send_as(self, Some(target)).await
    }
}

/// Sends `request` to `target`, or to where its address is.
async fn send_as(
    request: reqwest::RequestBuilder,
    target: Option<ClientTarget>,
) -> Result<reqwest::Response, reqwest::Error> {
    let (client, built) = request.build_split();
    let mut request = built?;
    let method = request.method().as_str().to_string();
    let target = target.unwrap_or_else(|| classify_target(request.url().as_str()));
    let mut span = match target {
        ClientTarget::Internal => span_of(&mut request),
        ClientTarget::External => CallSpan::default(),
    };
    let started = Instant::now();
    let result = client.execute(request).outside().await;
    let status = result.as_ref().map_or(0, |resp| resp.status().as_u16());
    record_request_with_target(&method, target, status, started.elapsed());
    match &result {
        Ok(_) => {
            span.say("http.response.status_code", i64::from(status));
            if status < 400 {
                span.answered();
            } else {
                span.failed(&status.to_string(), "");
            }
        }
        Err(error) if error.is_timeout() => span.failed("TimeoutError", &error.to_string()),
        Err(error) if error.is_connect() => span.failed("ConnectError", &error.to_string()),
        Err(error) => span.failed("RequestError", &error.to_string()),
    }
    result
}

/// The span of `request` to one of OneUptime's own services, which is told to go on from it. It
/// is none where no trace is sent.
fn span_of(request: &mut reqwest::Request) -> CallSpan {
    let url = request.url();
    let span = CallSpan::of_request(
        request.method().as_str(),
        url.scheme(),
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or_default(),
    );
    let header = span.traceparent();
    let header = header.and_then(|header| HeaderValue::from_str(&header).ok());
    if let Some(header) = header {
        request.headers_mut().insert("traceparent", header);
    }
    span
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, routing::get, Router};
    use ou_runtime::app_metrics::http::{CLIENT_REQUEST_COUNT, CLIENT_REQUEST_DURATION};
    use tokio::net::TcpListener;

    /// Replaces the process-wide internal host set used to classify `http.client.target`.
    fn configure_internal_hosts(hosts: BTreeSet<String>) {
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

    /// The service that is asked goes on from the span of the request to it. Nobody else is told
    /// of a trace.
    #[tokio::test]
    async fn a_request_to_another_service_of_oneuptime_is_a_span_of_its_trace() -> TestResult {
        use ou_runtime::own_telemetry::{own_telemetry_collector, OtlpSpanStatus};
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let told = |headers: axum::http::HeaderMap| async move {
            let trace = headers.get("traceparent");
            let trace = trace.and_then(|trace| trace.to_str().ok());
            (StatusCode::NOT_FOUND, trace.unwrap_or("none").to_string())
        };
        let app = Router::new().route("/", get(told));
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = crate::trusting_process_roots(reqwest::Client::builder()).build()?;
        let ask = |target| client.get(&url).send_measured_as(target);

        let collector = own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let tee = collector.tee_subscriber(tracing::Dispatch::none());
        let _traces = tracing::subscriber::set_default(tee);
        assert_eq!(ask(ClientTarget::Internal).await?.text().await?, "none");
        let answers = async {
            let ours = ask(ClientTarget::Internal).await?.text().await?;
            let theirs = ask(ClientTarget::External).await?.text().await?;
            Ok::<_, reqwest::Error>((ours, theirs))
        };
        let request = tracing::info_span!("request");
        let (ours, theirs) = tracing::Instrument::instrument(answers, request).await?;
        assert_eq!(theirs, "none");

        let mut spans = collector.drain_spans(100);
        spans.retain(|span| matches!(span.name.as_str(), "GET" | "request"));
        let [call, request] = spans.as_slice() else {
            return Err(format!("not one call of a request: {spans:?}").into());
        };
        assert_eq!(ours, format!("00-{}-{}-01", request.trace_id, call.span_id));
        assert_eq!(call.parent_span_id.as_ref(), Some(&request.span_id));
        assert_eq!(call.status, OtlpSpanStatus::Error(String::new()));
        let status = ("http.response.status_code".to_string(), 404.into());
        assert!(call.attributes.contains(&status), "{call:?}");
        server.abort();
        Ok(())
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
