//! What Node's `StartServer` puts in front of every route, outermost first:
//! the request id (`RequestId`), CORS (`CorsMiddleware`), the headers every
//! answer carries (`setDefaultHeaders`: `X-Content-Type-Options`, and HSTS
//! on an HTTPS installation's own address), `no-store` by default under
//! `/api` (`NoStoreByDefault`), the request body limit, and the whole numbers of
//! a program's body; and behind every route, the answer to a request none of
//! them takes (`addDefaultRoutes`).

use std::borrow::Cow;
use std::future::Future;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE, EXPIRES, PRAGMA,
    REFERRER_POLICY, RETRY_AFTER, STRICT_TRANSPORT_SECURITY, UPGRADE, X_CONTENT_TYPE_OPTIONS,
    X_FRAME_OPTIONS,
};
use axum::http::uri::PathAndQuery;
use axum::http::{HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_base_api::model_named_with_capitals;
use ou_config::{AppConfig, EnvSource};
use ou_frontend_host::ingress::{resolve_request_id, HEADER_X_REQUEST_ID};
use ou_ingest::wire::ReplacedRequestId;
use ou_security::http_guards::{
    is_ingest_request_path, request_body_limit_for_path, request_body_too_large_response,
    CorsConfig, GzipRequestBody, RequestBodyLimit, SameOriginRequest,
};
use ou_telemetry::decode_budget::{
    TelemetryDecodeByteBudget, DEFAULT_DECODE_BUDGET_TIMEOUT,
    DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
};
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Value};
use tower::ServiceExt as _;

use self::PathSeg::{Lit, Param};

mod refusals;
mod whole_numbers;

/// What `/api` answers carry when their route says nothing of caching
/// (Node's `NO_STORE_BY_DEFAULT_HEADERS`).
pub const NO_STORE_BY_DEFAULT_HEADERS: [(&str, &str); 3] = [
    ("cache-control", "no-store, no-cache, must-revalidate"),
    ("pragma", "no-cache"),
    ("expires", "0"),
];

/// How long a browser keeps to HTTPS when `HSTS_MAX_AGE_SECONDS` says
/// nothing usable: a year.
pub const DEFAULT_HSTS_MAX_AGE_SECONDS: u64 = 365 * 24 * 60 * 60;

/// The middleware's settings, read once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSettings {
    /// The largest request body an ordinary route reads (`REQUEST_BODY_MAX_BYTES`).
    pub body_limit: usize,
    /// The largest JSON value count an ordinary route reads (`REQUEST_BODY_MAX_JSON_VALUES`).
    pub body_limit_json_values: usize,
    /// The installation's own host name, when it is served over HTTPS and
    /// is a name a browser may be pinned to; and the `max-age` it is pinned for.
    pub hsts: Option<(String, u64)>,
    /// The installation's own host name (`HOST`): a page there is ours, whatever `Host` a proxy
    /// in front writes.
    pub host: Option<String>,
}

impl HttpSettings {
    /// The settings `config` and `env` give.
    pub fn new(config: &AppConfig, env: &EnvSource) -> Self {
        let hsts = (config.http_protocol == "https")
            .then(|| hostname_of(&config.host))
            .flatten()
            .filter(|host| !is_never_pinned(host))
            .map(|host| (host, hsts_max_age(env.get("HSTS_MAX_AGE_SECONDS"))));
        let ordinary = RequestBodyLimit::ordinary_from_env(env);
        Self {
            body_limit: ordinary.bytes,
            body_limit_json_values: ordinary.values,
            hsts,
            host: hostname_of(&config.host),
        }
    }

    fn ordinary_body_limit(&self) -> RequestBodyLimit {
        RequestBodyLimit {
            bytes: self.body_limit,
            values: self.body_limit_json_values,
            objects_arrays_and_strings: self.body_limit_json_values,
        }
    }
}

/// `HSTS_MAX_AGE_SECONDS` as Node reads it: digits, or a year.
pub fn hsts_max_age(raw: Option<&str>) -> u64 {
    let trimmed = raw.unwrap_or_default().trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return DEFAULT_HSTS_MAX_AGE_SECONDS;
    }
    trimmed.parse().unwrap_or(DEFAULT_HSTS_MAX_AGE_SECONDS)
}

/// The host name in an authority (`host[:port]`), lowercased and without a
/// trailing dot, as Node's `RequestTransport.hostnameOf` reads it.
pub fn hostname_of(authority: &str) -> Option<String> {
    let value = authority.trim();
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | ',' | '\\'))
    {
        return None;
    }
    let host = if let Some(rest) = value.strip_prefix('[') {
        let end = rest.find(']')?;
        format!("[{}]", &rest[..end])
    } else {
        value.split(':').next().unwrap_or_default().to_string()
    };
    let host = host.to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host).to_string();
    (!host.is_empty()).then_some(host)
}

/// A host a browser is never pinned to HTTPS for: `localhost`, and addresses.
pub fn is_never_pinned(hostname: &str) -> bool {
    if hostname == "localhost" || hostname.ends_with(".localhost") {
        return true;
    }
    let address = hostname
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(hostname);
    address.parse::<std::net::IpAddr>().is_ok()
}

/// A request that takes no more memory than this once it is read waits for no other: a heartbeat,
/// an alert of another tool, the report of a usual server.
const READ_AT_ONCE_BYTES: usize = 4 * 1024 * 1024;

/// How soon a request that there is no memory for may come again, in seconds.
const NO_ROOM_RETRY_AFTER_SECONDS: u64 = 5;

/// What request bodies are held to.
struct BodyLimits {
    /// Each of them, on a route that has no limit of its own.
    ordinary: RequestBodyLimit,
    /// The larger ones that are read at the same time, together. Reports ([`is_report_path`])
    /// wait for no other request, and telemetry has a budget of its own
    /// (`ou_telemetry::decode_budget::global`).
    reports: TelemetryDecodeByteBudget,
    others: TelemetryDecodeByteBudget,
}

impl BodyLimits {
    fn new(settings: &HttpSettings) -> Self {
        let budget = || TelemetryDecodeByteBudget::new(DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES);
        Self {
            ordinary: settings.ordinary_body_limit(),
            reports: budget(),
            others: budget(),
        }
    }
}

/// Where what OneUptime watches reports to it: servers, probes and emails. Heartbeats and alerts
/// of other tools do too, and are read by their route, which has memory of its own for them.
const REPORTS_GO_TO: [&str; 6] = [
    "server-monitor-ingest",
    "server-monitor",
    "probe-ingest",
    "ingestor",
    "probe",
    "incoming-email",
];

fn is_report_path(path: &str) -> bool {
    let first = path.split('/').find(|segment| !segment.is_empty());
    first.is_some_and(|first| REPORTS_GO_TO.contains(&first))
}

/// `router` behind Node's middleware (pre-routing Express path normalization,
/// request id, CORS, the HTTP metrics, security headers, `/api` `no-store`, and
/// per-route request body limits with bounded gzip inflation and Node's JSON `413`
/// responses). As in Node's `StartServer`, each request is counted in the HTTP
/// metrics right after CORS, so a body refused as too large is counted too.
/// Large bodies that come at the same time wait for each other ([`BodyLimits`]).
pub fn wrap(router: Router, settings: &HttpSettings) -> Router {
    let bodies = Arc::new(BodyLimits::new(settings));
    let settings = Arc::new(settings.clone());
    let router = refusals::are_said_in_words(whole_numbers::are_read_by(router));
    let inner = router
        .layer(middleware::from_fn_with_state(
            Arc::clone(&settings),
            cookie_csrf_guard,
        ))
        .layer(middleware::from_fn_with_state(bodies, request_body_limit))
        .layer(middleware::from_fn(no_store_by_default))
        .layer(middleware::from_fn_with_state(settings, default_headers))
        .layer(middleware::from_fn(ou_runtime::http_metrics_middleware))
        .layer(middleware::from_fn(cors))
        .layer(middleware::from_fn(request_id));

    Router::new().fallback_service(inner.map_request(|mut request: Request| {
        rewrite_request_uri(&mut request);
        request
    }))
}

#[derive(Clone, Copy)]
enum PathSeg {
    Lit(&'static str),
    Param,
}

struct CaseRule {
    prefix: bool,
    segs: &'static [PathSeg],
}

const fn exact_rule(segs: &'static [PathSeg]) -> CaseRule {
    CaseRule {
        prefix: false,
        segs,
    }
}

const fn prefix_rule(segs: &'static [PathSeg]) -> CaseRule {
    CaseRule { prefix: true, segs }
}

const CASE_RULES: &[CaseRule] = &[
    // Health & runtime probes
    exact_rule(&[Lit("status")]),
    exact_rule(&[Lit("status"), Lit("live")]),
    exact_rule(&[Lit("status"), Lit("ready")]),
    exact_rule(&[Lit("status"), Lit("database")]),
    exact_rule(&[Lit("status"), Lit("cache")]),
    exact_rule(&[Lit("status"), Lit("analytics")]),
    // Sentry ingest (preserving {sentryProjectId})
    exact_rule(&[
        Lit("telemetry"),
        Lit("sentry"),
        Lit("api"),
        Param,
        Lit("envelope"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("sentry"),
        Lit("api"),
        Param,
        Lit("store"),
    ]),
    exact_rule(&[Lit("sentry"), Lit("api"), Param, Lit("envelope")]),
    exact_rule(&[Lit("sentry"), Lit("api"), Param, Lit("store")]),
    // Pyroscope gRPC-over-HTTP push (canonical mixed case)
    exact_rule(&[
        Lit("telemetry"),
        Lit("pyroscope"),
        Lit("push.v1.PusherService"),
        Lit("Push"),
    ]),
    exact_rule(&[Lit("pyroscope"), Lit("push.v1.PusherService"), Lit("Push")]),
    // Compatible observability endpoints (Prometheus, Loki, Splunk, Datadog)
    exact_rule(&[
        Lit("telemetry"),
        Lit("prometheus"),
        Lit("api"),
        Lit("v1"),
        Lit("write"),
    ]),
    exact_rule(&[Lit("prometheus"), Lit("api"), Lit("v1"), Lit("write")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("loki"),
        Lit("api"),
        Lit("v1"),
        Lit("push"),
    ]),
    exact_rule(&[Lit("loki"), Lit("api"), Lit("v1"), Lit("push")]),
    exact_rule(&[Lit("telemetry"), Lit("services"), Lit("collector")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("services"),
        Lit("collector"),
        Lit("event"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("services"),
        Lit("collector"),
        Lit("event"),
        Lit("1.0"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("services"),
        Lit("collector"),
        Lit("raw"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("services"),
        Lit("collector"),
        Lit("health"),
    ]),
    exact_rule(&[Lit("services"), Lit("collector")]),
    exact_rule(&[Lit("services"), Lit("collector"), Lit("event")]),
    exact_rule(&[Lit("services"), Lit("collector"), Lit("event"), Lit("1.0")]),
    exact_rule(&[Lit("services"), Lit("collector"), Lit("raw")]),
    exact_rule(&[Lit("services"), Lit("collector"), Lit("health")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v2"),
        Lit("logs"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v2"), Lit("logs")]),
    exact_rule(&[Lit("telemetry"), Lit("api"), Lit("v2"), Lit("logs")]),
    exact_rule(&[Lit("api"), Lit("v2"), Lit("logs")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v1"),
        Lit("series"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v1"), Lit("series")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v2"),
        Lit("series"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v2"), Lit("series")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("beta"),
        Lit("sketches"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("beta"), Lit("sketches")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v1"),
        Lit("check_run"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v1"), Lit("check_run")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v1"),
        Lit("validate"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v1"), Lit("validate")]),
    exact_rule(&[Lit("telemetry"), Lit("datadog"), Lit("intake")]),
    exact_rule(&[Lit("datadog"), Lit("intake")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v1"),
        Lit("metadata"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v1"), Lit("metadata")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v0.2"),
        Lit("traces"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v0.2"), Lit("traces")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("datadog"),
        Lit("api"),
        Lit("v0.2"),
        Lit("stats"),
    ]),
    exact_rule(&[Lit("datadog"), Lit("api"), Lit("v0.2"), Lit("stats")]),
    exact_rule(&[Lit("telemetry"), Lit("datadog"), Lit("v0.3"), Lit("traces")]),
    exact_rule(&[Lit("datadog"), Lit("v0.3"), Lit("traces")]),
    exact_rule(&[Lit("telemetry"), Lit("datadog"), Lit("v0.4"), Lit("traces")]),
    exact_rule(&[Lit("datadog"), Lit("v0.4"), Lit("traces")]),
    exact_rule(&[Lit("telemetry"), Lit("datadog"), Lit("v0.5"), Lit("traces")]),
    exact_rule(&[Lit("datadog"), Lit("v0.5"), Lit("traces")]),
    // OTLP, Session Replay, Cloud Streams, Vercel, Secondary Telemetry
    exact_rule(&[Lit("telemetry"), Lit("otlp"), Lit("v1"), Lit("traces")]),
    exact_rule(&[Lit("telemetry"), Lit("otlp"), Lit("v1"), Lit("metrics")]),
    exact_rule(&[Lit("telemetry"), Lit("otlp"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("telemetry"), Lit("otlp"), Lit("v1"), Lit("profiles")]),
    exact_rule(&[Lit("telemetry"), Lit("otlp"), Lit("v1"), Lit("validate")]),
    exact_rule(&[Lit("otlp"), Lit("v1"), Lit("traces")]),
    exact_rule(&[Lit("otlp"), Lit("v1"), Lit("metrics")]),
    exact_rule(&[Lit("otlp"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("otlp"), Lit("v1"), Lit("profiles")]),
    exact_rule(&[Lit("otlp"), Lit("v1"), Lit("validate")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("session-replay"),
        Lit("v1"),
        Lit("chunk"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("session-replay"),
        Lit("v1"),
        Lit("config"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("session-replay"),
        Lit("v1"),
        Lit("validate"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("session-replay"),
        Lit("v1"),
        Lit("events"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("session-replay"),
        Lit("v1"),
        Lit("recorder.js"),
    ]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("session-replay"),
        Lit("latest"),
        Param,
    ]),
    exact_rule(&[Lit("session-replay"), Lit("v1"), Lit("chunk")]),
    exact_rule(&[Lit("session-replay"), Lit("v1"), Lit("config")]),
    exact_rule(&[Lit("session-replay"), Lit("v1"), Lit("validate")]),
    exact_rule(&[Lit("session-replay"), Lit("v1"), Lit("events")]),
    exact_rule(&[Lit("session-replay"), Lit("v1"), Lit("recorder.js")]),
    exact_rule(&[Lit("session-replay"), Lit("latest"), Param]),
    exact_rule(&[Lit("telemetry"), Lit("fluentd"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("fluentd"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("telemetry"), Lit("syslog"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("syslog"), Lit("v1"), Lit("logs")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("aws-firehose"),
        Lit("v1"),
        Lit("metrics"),
    ]),
    exact_rule(&[Lit("aws-firehose"), Lit("v1"), Lit("metrics")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("aws-firehose"),
        Lit("v1"),
        Lit("logs"),
    ]),
    exact_rule(&[Lit("aws-firehose"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("telemetry"), Lit("gcp-pubsub"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("gcp-pubsub"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("telemetry"), Lit("vercel"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("vercel"), Lit("v1"), Lit("logs")]),
    exact_rule(&[Lit("telemetry"), Lit("pyroscope"), Lit("ingest")]),
    exact_rule(&[Lit("pyroscope"), Lit("ingest")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("source-maps"),
        Lit("v1"),
        Lit("upload"),
    ]),
    exact_rule(&[Lit("source-maps"), Lit("v1"), Lit("upload")]),
    exact_rule(&[Lit("telemetry"), Lit("dsyms"), Lit("v1"), Lit("upload")]),
    exact_rule(&[Lit("dsyms"), Lit("v1"), Lit("upload")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("change-events"),
        Lit("v1"),
        Lit("ingest"),
    ]),
    exact_rule(&[Lit("change-events"), Lit("v1"), Lit("ingest")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("security-events"),
        Lit("v1"),
        Lit("ingest"),
    ]),
    exact_rule(&[Lit("security-events"), Lit("v1"), Lit("ingest")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("openlineage"),
        Lit("api"),
        Lit("v1"),
        Lit("lineage"),
    ]),
    exact_rule(&[Lit("openlineage"), Lit("api"), Lit("v1"), Lit("lineage")]),
    exact_rule(&[Lit("telemetry"), Lit("dbt"), Lit("v1"), Lit("artifacts")]),
    exact_rule(&[Lit("dbt"), Lit("v1"), Lit("artifacts")]),
    exact_rule(&[Lit("telemetry"), Lit("kubernetes-cost"), Lit("ingest")]),
    exact_rule(&[Lit("kubernetes-cost"), Lit("ingest")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("android-agent"),
        Lit("v1"),
        Lit("log-sessions"),
    ]),
    exact_rule(&[Lit("android-agent"), Lit("v1"), Lit("log-sessions")]),
    exact_rule(&[Lit("telemetry"), Lit("opamp"), Lit("v1")]),
    exact_rule(&[Lit("opamp"), Lit("v1")]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("fivetran"),
        Lit("v1"),
        Lit("webhook"),
        Param,
    ]),
    exact_rule(&[Lit("fivetran"), Lit("v1"), Lit("webhook"), Param]),
    exact_rule(&[
        Lit("telemetry"),
        Lit("airbyte"),
        Lit("v1"),
        Lit("webhook"),
        Param,
    ]),
    exact_rule(&[Lit("airbyte"), Lit("v1"), Lit("webhook"), Param]),
    exact_rule(&[Lit("telemetry-writer"), Lit("insert")]),
    // Incoming request / heartbeat / server monitor / incoming email / probe ingest
    // (preserving secret keys and test IDs verbatim)
    exact_rule(&[
        Lit("incoming-request-ingest"),
        Lit("incoming-request"),
        Param,
    ]),
    exact_rule(&[Lit("incoming-request"), Param]),
    exact_rule(&[Lit("heartbeat"), Param]),
    exact_rule(&[
        Lit("server-monitor-ingest"),
        Lit("server-monitor"),
        Lit("secret-key"),
        Lit("verify"),
        Param,
    ]),
    exact_rule(&[
        Lit("server-monitor-ingest"),
        Lit("server-monitor"),
        Lit("response"),
        Lit("ingest"),
        Param,
    ]),
    exact_rule(&[
        Lit("server-monitor"),
        Lit("secret-key"),
        Lit("verify"),
        Param,
    ]),
    exact_rule(&[Lit("server-monitor"), Lit("response"), Lit("ingest"), Param]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("incoming-email"),
        Lit("sendgrid"),
        Param,
    ]),
    exact_rule(&[Lit("incoming-email"), Lit("sendgrid"), Param]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("response"),
        Lit("monitor-test-ingest"),
        Param,
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("response"),
        Lit("monitor-test-ingest"),
        Param,
    ]),
    exact_rule(&[
        Lit("probe"),
        Lit("response"),
        Lit("monitor-test-ingest"),
        Param,
    ]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("vmware"),
        Lit("collection"),
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("vmware"),
        Lit("collection"),
    ]),
    exact_rule(&[Lit("probe"), Lit("vmware"), Lit("collection")]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("openstack"),
        Lit("collection"),
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("openstack"),
        Lit("collection"),
    ]),
    exact_rule(&[Lit("probe"), Lit("openstack"), Lit("collection")]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("xcp-ng"),
        Lit("collection"),
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("xcp-ng"),
        Lit("collection"),
    ]),
    exact_rule(&[Lit("probe"), Lit("xcp-ng"), Lit("collection")]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("storage-array"),
        Lit("collection"),
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("storage-array"),
        Lit("collection"),
    ]),
    exact_rule(&[Lit("probe"), Lit("storage-array"), Lit("collection")]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("host"),
        Lit("collection"),
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("host"),
        Lit("collection"),
    ]),
    exact_rule(&[Lit("probe"), Lit("host"), Lit("collection")]),
    exact_rule(&[
        Lit("probe-ingest"),
        Lit("probe"),
        Lit("response"),
        Lit("ingest"),
    ]),
    exact_rule(&[
        Lit("ingestor"),
        Lit("probe"),
        Lit("response"),
        Lit("ingest"),
    ]),
    exact_rule(&[Lit("probe"), Lit("response"), Lit("ingest")]),
    prefix_rule(&[Lit("probe-ingest"), Lit("probe")]),
    prefix_rule(&[Lit("ingestor"), Lit("probe")]),
    prefix_rule(&[Lit("probe-ingest")]),
    prefix_rule(&[Lit("ingestor")]),
    prefix_rule(&[Lit("probe")]),
    // Webhooks, workflows, forms, imports, transcripts, custom-domain readiness
    exact_rule(&[Lit("workflow"), Lit("webhook"), Param]),
    exact_rule(&[Lit("workflow"), Lit("manual"), Lit("run"), Param]),
    prefix_rule(&[Lit("workflow")]),
    exact_rule(&[Lit("api"), Lit("huntress"), Lit("webhook"), Param]),
    exact_rule(&[Lit("api"), Lit("github"), Lit("webhook")]),
    exact_rule(&[Lit("api"), Lit("billing"), Lit("webhook")]),
    exact_rule(&[Lit("api"), Lit("gitlab"), Lit("webhook")]),
    exact_rule(&[Lit("api"), Lit("gitlab"), Lit("webhook"), Param]),
    exact_rule(&[Lit("api"), Lit("forgejo"), Lit("webhook")]),
    exact_rule(&[Lit("api"), Lit("forgejo"), Lit("webhook"), Param]),
    exact_rule(&[Lit("api"), Lit("gitea"), Lit("webhook")]),
    exact_rule(&[Lit("api"), Lit("gitea"), Lit("webhook"), Param]),
    exact_rule(&[Lit("api"), Lit("form"), Lit("public"), Param, Lit("submit")]),
    exact_rule(&[Lit("api"), Lit("form"), Lit("custom-domain"), Lit("submit")]),
    exact_rule(&[Lit("api"), Lit("tool-import"), Lit("upload")]),
    exact_rule(&[Lit("api"), Lit("security-watchlist"), Lit("import")]),
    exact_rule(&[
        Lit("api"),
        Lit("incident-video-call"),
        Param,
        Lit("transcript"),
    ]),
    exact_rule(&[
        Lit("api"),
        Lit("status-page"),
        Lit("custom-domain-readiness"),
        Param,
    ]),
    // Runner / runbook / AI agent ingest (preserving job IDs)
    exact_rule(&[Lit("runner-ingest"), Lit("job"), Param, Lit("heartbeat")]),
    exact_rule(&[Lit("runner-ingest"), Lit("job"), Param, Lit("result")]),
    exact_rule(&[
        Lit("runbook-agent-ingest"),
        Lit("job"),
        Param,
        Lit("heartbeat"),
    ]),
    exact_rule(&[
        Lit("runbook-agent-ingest"),
        Lit("job"),
        Param,
        Lit("result"),
    ]),
    exact_rule(&[
        Lit("kubernetes-ai-agent-ingest"),
        Lit("job"),
        Param,
        Lit("heartbeat"),
    ]),
    exact_rule(&[
        Lit("kubernetes-ai-agent-ingest"),
        Lit("job"),
        Param,
        Lit("result"),
    ]),
    exact_rule(&[
        Lit("resource-ai-agent-ingest"),
        Lit("job"),
        Param,
        Lit("heartbeat"),
    ]),
    exact_rule(&[
        Lit("resource-ai-agent-ingest"),
        Lit("job"),
        Param,
        Lit("result"),
    ]),
    exact_rule(&[
        Lit("host-ai-agent-ingest"),
        Lit("job"),
        Param,
        Lit("heartbeat"),
    ]),
    exact_rule(&[
        Lit("host-ai-agent-ingest"),
        Lit("job"),
        Param,
        Lit("result"),
    ]),
    prefix_rule(&[Lit("runbook")]),
    prefix_rule(&[Lit("runner-ingest")]),
    prefix_rule(&[Lit("runbook-agent-ingest")]),
    prefix_rule(&[Lit("kubernetes-ai-agent-ingest")]),
    prefix_rule(&[Lit("resource-ai-agent-ingest")]),
    prefix_rule(&[Lit("host-ai-agent-ingest")]),
    // SCIM, MCP, docs reports
    prefix_rule(&[Lit("api"), Lit("identity"), Lit("scim")]),
    prefix_rule(&[Lit("api"), Lit("identity"), Lit("status-page-scim")]),
    prefix_rule(&[Lit("scim")]),
    prefix_rule(&[Lit("status-page-scim")]),
    exact_rule(&[Lit("mcp")]),
    prefix_rule(&[Lit("mcp"), Lit("oauth")]),
    exact_rule(&[Lit("docs"), Lit("feedback")]),
    exact_rule(&[Lit("docs"), Lit("search"), Lit("found-nothing")]),
];

fn apply_case_rule(rule: &CaseRule, segments: &[&str]) -> Option<String> {
    let len_ok = if rule.prefix {
        segments.len() >= rule.segs.len()
    } else {
        segments.len() == rule.segs.len()
    };
    if !len_ok {
        return None;
    }
    for (spec, actual) in rule.segs.iter().zip(segments.iter()) {
        match spec {
            PathSeg::Lit(canonical) if !actual.eq_ignore_ascii_case(canonical) => return None,
            PathSeg::Param if actual.is_empty() => return None,
            _ => {}
        }
    }
    let mut out = String::new();
    for (spec, actual) in rule.segs.iter().zip(segments.iter()) {
        out.push('/');
        match spec {
            PathSeg::Lit(canonical) => out.push_str(canonical),
            PathSeg::Param => out.push_str(actual),
        }
    }
    if rule.prefix {
        for tail in &segments[rule.segs.len()..] {
            out.push('/');
            out.push_str(tail);
        }
    }
    Some(out)
}

fn is_kebab_route_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `path` is in lower case but names a model whose routes are not.
fn names_a_model_with_capitals(path: &str) -> bool {
    path.strip_prefix("/api/")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|name| model_named_with_capitals(name).is_some())
}

fn normalize_static_case(path: &str) -> Option<String> {
    let rest = path.strip_prefix('/')?;
    if rest.is_empty() {
        return None;
    }
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return None;
    }

    for rule in CASE_RULES {
        if let Some(rewritten) = apply_case_rule(rule, &segments) {
            return Some(rewritten);
        }
    }

    // Generic `/api/<model>[/<action> | /<id>/<action>]`: lowercase only the static
    // `/api`, kebab-case model/feature segment (as its routes are written), and known
    // CRUD action keywords, preserving IDs and any deeper tokens verbatim.
    if segments[0].eq_ignore_ascii_case("api") {
        let mut out = String::with_capacity(path.len());
        out.push_str("/api");
        for (idx, &seg) in segments.iter().enumerate().skip(1) {
            out.push('/');
            if idx == 1 && is_kebab_route_segment(seg) {
                let lower = seg.to_ascii_lowercase();
                out.push_str(model_named_with_capitals(&lower).unwrap_or(&lower));
                continue;
            }
            let lowercase_seg = (idx == 2
                && segments.len() == 3
                && matches!(
                    seg.to_ascii_lowercase().as_str(),
                    "get-list" | "count" | "count-by-group" | "record-ownership"
                ))
                || (idx == 3
                    && segments.len() == 4
                    && matches!(
                        seg.to_ascii_lowercase().as_str(),
                        "get-item" | "update-item" | "delete-item" | "markdown-files" | "move"
                    ));
            if lowercase_seg {
                out.push_str(&seg.to_ascii_lowercase());
            } else {
                out.push_str(seg);
            }
        }
        return Some(out);
    }

    None
}

/// Collapses consecutive `/` characters in a request path into a single `/`,
/// matching Express router mount normalization (`//otlp/v1/logs` -> `/otlp/v1/logs`,
/// `/api//monitor/get-list` -> `/api/monitor/get-list`).
fn collapse_slashes(path: &str) -> Cow<'_, str> {
    if !path.contains("//") {
        return Cow::Borrowed(path);
    }
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = false;
    for ch in path.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    Cow::Owned(out)
}

/// `path` as its route is looked for: with runs of slashes collapsed and without its trailing
/// slashes, as Express finds a route whether its address ends in a slash or doubles one. A folder
/// of the docs' own files (`/docs/static/`) keeps its trailing slash: asked for without one, it
/// is answered with a redirect to its address with one, as `serve-static` answers it, so taking
/// that slash off again would send a browser round in circles.
pub(crate) fn without_trailing_slashes(path: &str) -> Cow<'_, str> {
    let collapsed = collapse_slashes(path);
    let is_docs_folder = collapsed
        .strip_prefix("/docs/static/")
        .is_some_and(|folder| !folder.trim_matches('/').is_empty());
    if collapsed.len() <= 1 || is_docs_folder {
        return collapsed;
    }
    let stripped = match collapsed.trim_end_matches('/') {
        "" => "/",
        stripped => stripped,
    };
    if stripped == path {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(stripped.to_string())
    }
}

/// The records that had another name under `/api` before, with the name they have now. The
/// Runner was the Runbook Agent up to version 11, and scripts written for that name keep
/// working, as the upgrade page says.
const RENAMED_RECORDS: [(&str, &str); 4] = [
    ("runbook-agent", "runner"),
    ("runbook-agent-job", "runner-job"),
    ("runbook-agent-owner-team", "runner-owner-team"),
    ("runbook-agent-owner-user", "runner-owner-user"),
];

/// `path` with the name its records have now, when it gives them the one of before
/// ([`RENAMED_RECORDS`]). What stands behind the name stays as it came.
fn under_its_new_name(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/api/")?;
    let (name, behind) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (_, now) = RENAMED_RECORDS.iter().find(|(before, _)| *before == name)?;
    Some(format!("/api/{now}{behind}"))
}

/// Normalizes a request path before Axum routing (Express default parity:
/// neither `strict` nor `caseSensitive`):
/// - Collapses runs of `/` and strips trailing slashes (`without_trailing_slashes`).
/// - Canonicalizes known static route segments case-insensitively while
///   preserving path parameters (secret keys, UUIDs, base64 tokens, slugs,
///   and asset filenames) in their exact original case.
/// - Gives records that had another name before the one they have now
///   (`under_its_new_name`).
pub fn normalize_path(path: &str) -> Cow<'_, str> {
    let trimmed = without_trailing_slashes(path);
    let has_case_to_settle = trimmed.bytes().any(|b| b.is_ascii_uppercase())
        || trimmed.contains("pusherservice")
        || names_a_model_with_capitals(&trimmed);
    let settled = if has_case_to_settle {
        normalize_static_case(&trimmed).map_or(trimmed, Cow::Owned)
    } else {
        trimmed
    };
    under_its_new_name(&settled).map_or(settled, Cow::Owned)
}

fn rewrite_request_uri(request: &mut Request) {
    let uri = request.uri().clone();
    let normalized = normalize_path(uri.path());
    if normalized.as_ref() == uri.path() {
        return;
    }
    let path_and_query = match uri.query() {
        Some(query) => format!("{normalized}?{query}"),
        None => normalized.into_owned(),
    };
    if let Ok(pq) = PathAndQuery::try_from(path_and_query) {
        let mut parts = uri.into_parts();
        parts.path_and_query = Some(pq);
        if let Ok(rebuilt) = Uri::from_parts(parts) {
            *request.uri_mut() = rebuilt;
        }
    }
}

fn is_json_response(response: &Response) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ct| {
            let media = ct.split(';').next().unwrap_or("").trim();
            media.eq_ignore_ascii_case("application/json")
                || (media.len() > 5
                    && media
                        .get(media.len() - 5..)
                        .is_some_and(|suffix| suffix.eq_ignore_ascii_case("+json")))
        })
}

/// Applies Node's per-route request body limits (`RequestBodyLimit.ts`): 1 MiB
/// by default (`REQUEST_BODY_MAX_BYTES`), 50 MiB for large routes (including
/// `/kubernetes-ai-agent-ingest/*`, `/resource-ai-agent-ingest/*`, and
/// `/host-ai-agent-ingest/*`), tighter caps for small routes, bounded gzip
/// inflation for non-ingest routes (including Runner and AI agent ingest
/// `Content-Encoding: gzip` bodies > 1 KiB, `#14471`), and Node's JSON `413`
/// refusal instead of Axum's plain-text rejection.
///
/// A large body is unpacked and read once there is memory for what it takes. It has that until
/// its request is answered.
async fn request_body_limit(
    State(bodies): State<Arc<BodyLimits>>,
    mut request: Request,
    next: Next,
) -> Response {
    let (limit, is_ingest, budget) = {
        let path = request.uri().path();
        let limit = request_body_limit_for_path(path, bodies.ordinary);
        let budget = if is_report_path(path) {
            &bodies.reports
        } else {
            &bodies.others
        };
        (limit, is_ingest_request_path(path), budget)
    };

    // Apply this route's byte cap to Axum extractors (`Bytes`, `Json`, `Form`, `String`).
    // Routers that set their own cap or stream `Body` directly (OTLP, Session Replay's
    // tighter 2 MiB cap, compatible ingest) keep their own limits.
    DefaultBodyLimit::max(limit.bytes).apply(&mut request);

    if is_ingest {
        return next.run(request).await;
    }

    let declared_len = request
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.trim().parse::<usize>().ok());
    if declared_len.is_some_and(|len| len > limit.bytes) {
        return request_body_too_large_response(limit.bytes);
    }

    let guard = GzipRequestBody::new(limit);
    let (request, memory) = match guard.receive(request).await {
        Ok(received) => received,
        Err(refusal) => return refusal,
    };
    let answering = guard.handle(request, next);
    let response = if memory <= READ_AT_ONCE_BYTES {
        answering.await
    } else {
        with_memory(budget, memory, answering).await
    };

    if response.status() == StatusCode::PAYLOAD_TOO_LARGE && !is_json_response(&response) {
        return request_body_too_large_response(limit.bytes);
    }

    response
}

/// Reads and answers a request once there are `bytes` of memory for it, or says that it is to come
/// again.
async fn with_memory(
    budget: &TelemetryDecodeByteBudget,
    bytes: usize,
    answering: impl Future<Output = Response>,
) -> Response {
    match budget
        .acquire(bytes, Some(DEFAULT_DECODE_BUDGET_TIMEOUT))
        .await
    {
        Ok(_held) => answering.await,
        Err(no_room) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(RETRY_AFTER, HeaderValue::from(NO_ROOM_RETRY_AFTER_SECONDS))],
            Json(json!({"error": no_room.to_string()})),
        )
            .into_response(),
    }
}

/// Keeps a well-formed `X-Request-Id`, or makes one, and answers with it.
async fn request_id(mut request: Request, next: Next) -> Response {
    let sent = request.headers().get(&HEADER_X_REQUEST_ID).cloned();
    let id = resolve_request_id(sent.as_ref().and_then(|value| value.to_str().ok()));
    let value = HeaderValue::from_str(&id).unwrap_or(HeaderValue::from_static("unknown"));
    if sent.as_ref() != Some(&value) {
        request.extensions_mut().insert(ReplacedRequestId(sent));
    }
    request
        .headers_mut()
        .insert(HEADER_X_REQUEST_ID.clone(), value.clone());
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(HEADER_X_REQUEST_ID.clone(), value);
    response
}

fn is_queue_inspector_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/worker/inspect/queue" || lower.starts_with("/worker/inspect/queue/")
}

async fn cors(request: Request, next: Next) -> Response {
    if is_queue_inspector_path(request.uri().path()) {
        return next.run(request).await;
    }
    CorsConfig::default().handle(request, next).await
}

/// Whether `request` opens a WebSocket. That is a GET which browsers sign with their cookies and
/// send for the page of any site, without asking the server first.
fn opens_a_web_socket(request: &Request) -> bool {
    request
        .headers()
        .get(UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|protocol| protocol.trim().eq_ignore_ascii_case("websocket"))
        })
}

/// Refuses what a page of another site has a browser do with the cookies of the person who is
/// signed in there: every request that changes something, and every WebSocket, on every route
/// behind [`wrap`]. What other sites do send (SAML and OIDC sign-ins, webhooks, telemetry, forms
/// and subscriptions of status pages) and what carries a key of its own is let through.
async fn cookie_csrf_guard(
    State(settings): State<Arc<HttpSettings>>,
    request: Request,
    next: Next,
) -> Response {
    let only_reads = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) && !opens_a_web_socket(&request);
    if only_reads || SameOriginRequest::is_cross_origin_post_exempt(request.uri().path()) {
        return next.run(request).await;
    }
    let headers = request.headers();
    if SameOriginRequest::is_cookie_authenticated_browser_request(headers)
        && SameOriginRequest::is_sent_for_another_site(
            headers,
            request.uri(),
            settings.host.as_deref(),
        )
    {
        let err = build_error_response(
            ExceptionCode::NotAuthorizedException,
            "Cross-origin state-changing requests authenticated by cookies are not allowed.",
            ErrorField::Error,
            None,
            None,
            None,
        );
        return (StatusCode::FORBIDDEN, Json(err.body)).into_response();
    }
    next.run(request).await
}

/// Paths that must never be framed (clickjacking defense even when fronted directly
/// without bundled Nginx, leaving embeddable `/status-page`, `/public-dashboard`,
/// and `/form` routes untouched).
fn is_non_embeddable_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    const PREFIXES: [&str; 8] = [
        "/accounts",
        "/dashboard",
        "/admin",
        "/reference",
        "/docs",
        "/api-reference",
        "/api/user-notification-log-timeline/",
        "/worker/inspect/queue",
    ];
    PREFIXES.iter().any(|prefix| {
        if prefix.ends_with('/') {
            lower.starts_with(prefix)
        } else {
            lower == *prefix || lower.starts_with(&format!("{prefix}/"))
        }
    })
}

fn prefers_no_referrer(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    const PREFIXES: [&str; 5] = [
        "/accounts",
        "/dashboard",
        "/admin",
        "/worker/inspect/queue",
        "/api/user-notification-log-timeline/",
    ];
    PREFIXES.iter().any(|prefix| {
        if prefix.ends_with('/') {
            lower.starts_with(prefix)
        } else {
            lower == *prefix || lower.starts_with(&format!("{prefix}/"))
        }
    })
}

/// `X-Content-Type-Options: nosniff`, `Referrer-Policy`, clickjacking protection on
/// non-embeddable routes, and HSTS on an HTTPS installation's own address.
async fn default_headers(
    State(settings): State<Arc<HttpSettings>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let non_embeddable = is_non_embeddable_path(&path);
    let no_referrer = prefers_no_referrer(&path);
    let pinned = settings.hsts.as_ref().and_then(|(host, max_age)| {
        let requested = request
            .headers()
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok())
            .and_then(hostname_of);
        (requested.as_deref() == Some(host.as_str())).then(|| format!("max-age={max_age}"))
    });
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if !headers.contains_key(REFERRER_POLICY) {
        headers.insert(
            REFERRER_POLICY,
            HeaderValue::from_static(if no_referrer {
                "no-referrer"
            } else {
                "strict-origin-when-cross-origin"
            }),
        );
    }
    if non_embeddable {
        if !headers.contains_key(X_FRAME_OPTIONS) {
            headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        }
        if !headers.contains_key(CONTENT_SECURITY_POLICY) {
            headers.insert(
                CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("frame-ancestors 'none'"),
            );
        }
    }
    if let Some(value) = pinned.and_then(|value| HeaderValue::from_str(&value).ok()) {
        headers.insert(STRICT_TRANSPORT_SECURITY, value);
    }
    response
}

/// Whether `path` is under Node's `app.use("/api", ...)`.
pub fn is_api_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/api" || lower.starts_with("/api/")
}

/// Under `/api`, an answer that says nothing of caching is not kept.
async fn no_store_by_default(request: Request, next: Next) -> Response {
    let is_api = is_api_path(request.uri().path());
    let mut response = next.run(request).await;
    if is_api && !response.headers().contains_key(CACHE_CONTROL) {
        let headers = response.headers_mut();
        for (name, value) in [
            (CACHE_CONTROL, NO_STORE_BY_DEFAULT_HEADERS[0].1),
            (PRAGMA, NO_STORE_BY_DEFAULT_HEADERS[1].1),
            (EXPIRES, NO_STORE_BY_DEFAULT_HEADERS[2].1),
        ] {
            if !headers.contains_key(&name) {
                headers.insert(name, HeaderValue::from_static(value));
            }
        }
    }
    response
}

/// Node's answer to a request no route takes (`addDefaultRoutes`): 404 and
/// `{"message": "Page not found - <url>"}`. For a method the API does not use, such as `PATCH`,
/// Express answered a page of its own; here it is told the same as any other.
pub fn not_found(uri: &Uri) -> Response {
    let error = build_error_response(
        ExceptionCode::NotFoundException,
        &format!("Page not found - {uri}"),
        ErrorField::Message,
        None,
        None,
        None,
    );
    (
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::NOT_FOUND),
        Json(Value::Object(error.body)),
    )
        .into_response()
}

/// What a route answers before the boot has mounted it: 503, to be asked
/// again, as the boot gate in front of it answers meanwhile.
pub fn not_ready() -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "message": "The app is starting. Please try again in a few seconds." })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("5"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, Bytes};
    use axum::extract::{Path, Query};
    use axum::http::header::{CONNECTION, CONTENT_ENCODING, LOCATION};
    use axum::http::{Method, Request as HttpRequest};
    use axum::routing::{any, get, post, put};
    use http_body_util::BodyExt as _;
    use ou_frontend_host::docs::{
        DocsContentStore, DocsEngine, DocsPlaceholderContext, DocsScreenManifest,
    };
    use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
    use ou_ingest::compatible;
    use ou_ingest::monitor_ingest::{self, IncomingRequestMonitorPolicy, MonitorIngestState};
    use ou_security::http_guards::{
        DEFAULT_REQUEST_BODY_BYTES, DEFAULT_REQUEST_BODY_JSON_VALUES, LARGE_REQUEST_BODY_BYTES,
    };
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    // `gzip.compress(b'{"ok":true}')`
    const GZIP_OK_JSON: &[u8] = &[
        31, 139, 8, 0, 18, 187, 33, 107, 2, 255, 171, 86, 202, 207, 86, 178, 42, 41, 42, 77, 173,
        5, 0, 144, 95, 212, 167, 11, 0, 0, 0,
    ];

    fn default_settings() -> HttpSettings {
        HttpSettings {
            body_limit: DEFAULT_REQUEST_BODY_BYTES,
            body_limit_json_values: DEFAULT_REQUEST_BODY_JSON_VALUES,
            hsts: None,
            host: Some("oneuptime.example.com".to_string()),
        }
    }

    async fn read_body(response: Response) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        Ok(response.into_body().collect().await?.to_bytes().to_vec())
    }

    /// An Incoming Request monitor judges and shows the headers that it was sent, and no others.
    #[tokio::test]
    async fn an_incoming_request_is_kept_without_the_request_id_it_was_given() -> TestResult {
        let (state, jobs) = MonitorIngestState::in_memory();
        state.register_incoming_monitor(IncomingRequestMonitorPolicy {
            monitor_id: "monitor-1".to_string(),
            secret_key: "any-key".to_string(),
            require_secret: false,
            project_secrets: Vec::new(),
        });
        let app = wrap(monitor_ingest::router(state), &default_settings());
        for (sent, kept) in [
            (None, json!({})),
            (
                Some("0123abcd-request"),
                json!({ "x-request-id": "0123abcd-request" }),
            ),
            // This is none of ours, so the answer names another. The monitor sees what was sent.
            (Some("order 17"), json!({ "x-request-id": "order 17" })),
        ] {
            let mut request = HttpRequest::builder().uri("/incoming-request/any-key");
            if let Some(sent) = sent {
                request = request.header(&HEADER_X_REQUEST_ID, sent);
            }
            let answer = app.clone().oneshot(request.body(Body::empty())?).await?;
            assert_eq!(answer.status(), StatusCode::OK, "{sent:?}");
            assert!(answer.headers().contains_key(&HEADER_X_REQUEST_ID));
            let job = jobs.snapshot().pop().ok_or("nothing was taken")?;
            assert_eq!(job.payload["data"]["requestHeaders"], kept, "{sent:?}");
        }
        Ok(())
    }

    /// Whoever finds the address can send to it: a body is read once its key is a monitor's.
    #[tokio::test]
    async fn the_body_of_an_incoming_request_for_no_monitor_is_not_unpacked() -> TestResult {
        let (state, jobs) = MonitorIngestState::in_memory();
        state.register_incoming_monitor(IncomingRequestMonitorPolicy {
            monitor_id: "monitor-1".to_string(),
            secret_key: "a-key".to_string(),
            require_secret: false,
            project_secrets: Vec::new(),
        });
        let app = wrap(monitor_ingest::router(state), &default_settings());
        for (key, expected) in [
            ("a-key", StatusCode::BAD_REQUEST),
            ("no-key", StatusCode::OK),
        ] {
            let request = HttpRequest::post(format!("/incoming-request/{key}"))
                .header("content-encoding", "gzip")
                .body(Body::from("this is no gzip"))?;
            let answer = app.clone().oneshot(request).await?;
            assert_eq!(answer.status(), expected, "{key}");
        }
        assert!(jobs.snapshot().is_empty());
        Ok(())
    }

    #[test]
    fn normalize_path_strips_trailing_slashes_and_preserves_params_and_assets() {
        // Root stays root.
        assert_eq!(normalize_path("/"), "/");
        // Trailing slashes stripped on non-root paths.
        assert_eq!(
            normalize_path("/sentry/api/123/envelope/"),
            "/sentry/api/123/envelope"
        );
        assert_eq!(normalize_path("/api/monitor/"), "/api/monitor");
        assert_eq!(normalize_path("/status/live/"), "/status/live");
        assert_eq!(
            normalize_path("/incoming-request/AbCdEf-123_XyZ/"),
            "/incoming-request/AbCdEf-123_XyZ"
        );

        // Case-insensitive static segments preserve case-sensitive secret keys & IDs.
        assert_eq!(
            normalize_path("/Sentry/API/Proj_42/Envelope/"),
            "/sentry/api/Proj_42/envelope"
        );
        assert_eq!(
            normalize_path("/TELEMETRY/SENTRY/API/1/STORE/"),
            "/telemetry/sentry/api/1/store"
        );
        assert_eq!(
            normalize_path("/Heartbeat/Base64_Key-AbC/"),
            "/heartbeat/Base64_Key-AbC"
        );
        assert_eq!(
            normalize_path("/Incoming-Request/Base64_Key-AbC/"),
            "/incoming-request/Base64_Key-AbC"
        );
        assert_eq!(
            normalize_path("/Workflow/Webhook/SecRet_Token_99/"),
            "/workflow/webhook/SecRet_Token_99"
        );
        assert_eq!(
            normalize_path("/API/Form/Public/ShareKey_XyZ/Submit/"),
            "/api/form/public/ShareKey_XyZ/submit"
        );
        assert_eq!(
            normalize_path("/API/Monitor/550e8400-e29b-41d4-a716-446655440000/Update-Item/"),
            "/api/monitor/550e8400-e29b-41d4-a716-446655440000/update-item"
        );
        // A model whose routes are named with capitals is found however its path is written.
        for written in [
            "/api/onCallDutyPolicy-owner-user",
            "/api/oncalldutypolicy-owner-user",
            "/API/ONCALLDUTYPOLICY-OWNER-USER",
        ] {
            assert_eq!(normalize_path(written), "/api/onCallDutyPolicy-owner-user");
            assert_eq!(
                normalize_path(&format!("{written}/Get-List")),
                "/api/onCallDutyPolicy-owner-user/get-list"
            );
            assert_eq!(
                normalize_path(&format!("{written}/AbC-1/get-item")),
                "/api/onCallDutyPolicy-owner-user/AbC-1/get-item"
            );
        }
        assert_eq!(
            normalize_path("/Telemetry/Pyroscope/push.v1.pusherservice/push/"),
            "/telemetry/pyroscope/push.v1.PusherService/Push"
        );
        assert_eq!(
            normalize_path("/pyroscope/push.v1.PusherService/Push"),
            "/pyroscope/push.v1.PusherService/Push"
        );

        // Static frontend asset filenames and status-page slugs keep their exact case.
        assert_eq!(
            normalize_path("/dashboard/dist/Index-ABCD1234.js"),
            "/dashboard/dist/Index-ABCD1234.js"
        );
        assert_eq!(
            normalize_path("/status-page/MyPage/incidents"),
            "/status-page/MyPage/incidents"
        );
    }

    #[test]
    fn the_records_of_the_runbook_agent_are_found_under_its_old_name() {
        for (before, now) in [
            ("runbook-agent", "runner"),
            ("runbook-agent-job", "runner-job"),
            ("runbook-agent-owner-team", "runner-owner-team"),
            ("runbook-agent-owner-user", "runner-owner-user"),
        ] {
            for behind in [
                "",
                "/get-list",
                "/count",
                "/550e8400-e29b-41d4-a716-446655440000",
                "/550e8400-e29b-41d4-a716-446655440000/get-item",
                "/AbC-1/runbook-agent",
            ] {
                assert_eq!(
                    normalize_path(&format!("/api/{before}{behind}")),
                    format!("/api/{now}{behind}")
                );
            }
        }
        // As every other address: in capitals, with doubled slashes, and with a slash at its end.
        assert_eq!(
            normalize_path("/API/Runbook-Agent/AbC-1/Get-Item/"),
            "/api/runner/AbC-1/get-item"
        );
        assert_eq!(normalize_path("/api//runbook-agent"), "/api/runner");
        // Another name that begins or ends alike, and the name in another place, stay.
        for other in [
            "/api/runbook-agents",
            "/api/runbook-agents/get-list",
            "/api/runbook-agent-jobs/count",
            "/api/runbook-agent-owner",
            "/api/runbook-agent-ingest/heartbeat",
            "/api/my-runbook-agent",
            "/api/monitor/runbook-agent",
            "/runbook-agent/get-list",
            "/runbook-agent-ingest/heartbeat",
        ] {
            assert_eq!(normalize_path(other), other);
        }
    }

    /// Scripts written for the Runbook Agent, the Runner's name of before, get the answer of the
    /// Runner's address: by every method, with their query and their body.
    #[tokio::test]
    async fn a_request_under_the_runbook_agents_name_is_answered_as_the_runners() -> TestResult {
        async fn asked(request: HttpRequest<Body>) -> Result<Json<Value>, StatusCode> {
            let (parts, body) = request.into_parts();
            let body = body.collect().await.map_err(|_| StatusCode::BAD_REQUEST)?;
            Ok(Json(json!({
                "method": parts.method.as_str(),
                "address": parts.uri.to_string(),
                "body": String::from_utf8_lossy(&body.to_bytes()),
            })))
        }
        let mut routes = Router::new();
        for records in [
            "runner",
            "runner-job",
            "runner-owner-team",
            "runner-owner-user",
        ] {
            routes = routes
                .route(&format!("/api/{records}"), any(asked))
                .route(&format!("/api/{records}/{{*rest}}"), any(asked));
        }
        let app = wrap(routes, &default_settings());

        let requests = [
            (Method::POST, "", r#"{"data":{"name":"edge"}}"#),
            (Method::POST, "/get-list?skip=0&limit=2", r#"{"query":{}}"#),
            (Method::GET, "/get-list?limit=2", ""),
            (Method::POST, "/count", "{}"),
            (Method::GET, "/AbC-1", ""),
            (Method::PUT, "/AbC-1", r#"{"data":{"name":"core"}}"#),
            (Method::DELETE, "/AbC-1?force=true", ""),
        ];
        for (before, now) in RENAMED_RECORDS {
            for (method, behind, body) in &requests {
                let request = HttpRequest::builder()
                    .method(method)
                    .uri(format!("/api/{before}{behind}"))
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(*body))?;
                let response = app.clone().oneshot(request).await?;
                assert_eq!(response.status(), StatusCode::OK, "{method} {before}");
                let seen: Value = serde_json::from_slice(&read_body(response).await?)?;
                assert_eq!(
                    seen,
                    json!({
                        "method": method.as_str(),
                        "address": format!("/api/{now}{behind}"),
                        "body": body,
                    })
                );
            }
        }
        for other in ["/api/runbook-agents/get-list", "/api/runbook-agent-jobs"] {
            let request = HttpRequest::post(other).body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{other}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn trailing_slashes_and_case_insensitive_routes_preserve_query_and_keys() -> TestResult {
        let (state, store, buffer, _, _) = TelemetryState::in_memory();
        let mut sentry_key = TelemetryKeyPolicy::browser("k-br", "proj-1", "sentry-pub-key");
        sentry_key.allowed_origins = vec!["https://shop.example".to_string()];
        store.upsert_key(sentry_key);

        let routes = Router::new()
            .route("/", get(|| async { "root" }))
            .route(
                "/status/live",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    Json(json!({ "ok": true, "v": q.get("v") }))
                }),
            )
            .route("/api/monitor", post(|| async { StatusCode::OK }))
            .route(
                "/incoming-request/{key}",
                post(|Path(key): Path<String>| async move { Json(json!({ "key": key })) }),
            )
            .merge(compatible::router(state));

        let app = wrap(routes, &default_settings());

        // Root preserved.
        let root_resp = app
            .clone()
            .oneshot(HttpRequest::builder().uri("/").body(Body::empty())?)
            .await?;
        assert_eq!(root_resp.status(), StatusCode::OK);
        assert_eq!(read_body(root_resp).await?, b"root");

        // Trailing slash + query string preserved on `/status/live/?v=1`.
        let live_resp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/Status/Live/?v=check")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(live_resp.status(), StatusCode::OK);
        let live_json: Value = serde_json::from_slice(&read_body(live_resp).await?)?;
        assert_eq!(live_json, json!({ "ok": true, "v": "check" }));

        // Trailing slash on `/api/monitor/`.
        let mon_resp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/API/Monitor/")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(mon_resp.status(), StatusCode::OK);

        // Trailing slash + mixed case prefix preserves case-sensitive secret key verbatim.
        let key_resp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/Incoming-Request/AbCdEf_123-XyZ/")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(key_resp.status(), StatusCode::OK);
        let key_json: Value = serde_json::from_slice(&read_body(key_resp).await?)?;
        assert_eq!(key_json, json!({ "key": "AbCdEf_123-XyZ" }));

        // Sentry SDK envelope with trailing slash (both root & /telemetry, plus mixed case).
        let envelope = "{\"event_id\":\"9EC79C33-EC99-42AB-8353-589FCB2E04DC\"}\n{\"type\":\"event\"}\n{\"message\":\"boom\",\"level\":\"error\"}\n";
        for uri in [
            "/sentry/api/1/envelope/",
            "/telemetry/sentry/api/1/envelope/",
            "/Sentry/API/1/Envelope/?sentry_key=sentry-pub-key",
        ] {
            let mut builder = HttpRequest::builder()
                .method(Method::POST)
                .uri(uri)
                .header("origin", "https://shop.example");
            if !uri.contains("sentry_key=") {
                builder = builder.header(
                    "x-sentry-auth",
                    "Sentry sentry_version=7, sentry_key=sentry-pub-key",
                );
            }
            let resp = app
                .clone()
                .oneshot(builder.body(Body::from(envelope))?)
                .await?;
            assert_eq!(resp.status(), StatusCode::OK, "uri={uri}");
        }
        assert_eq!(buffer.rows_for_table("LogItemV3").len(), 3);

        // Missing Sentry key on trailing-slash URL reaches auth (401), never 404.
        let unauth = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/sentry/api/1/envelope/")
                    .body(Body::from(envelope))?,
            )
            .await?;
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        Ok(())
    }

    #[tokio::test]
    async fn per_route_body_limits_json_413_and_gzip_inflation_match_node() -> TestResult {
        let routes = Router::new()
            .route(
                "/api/file",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/monitor",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/status-page",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/dashboard/{id}",
                put(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/form/public/{key}/submit",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/notification/email/send",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/github/webhook",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/api/billing/webhook",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/runner-ingest/job/{id}/result",
                post(|Json(val): Json<Value>| async move { Json(val) }),
            )
            .route(
                "/docs/feedback",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            )
            .route(
                "/telemetry/session-replay/v1/chunk",
                post(|body: Body| async move {
                    // Emulates Session Replay's own 2 MiB body cap independent of http::wrap.
                    let collected = body
                        .collect()
                        .await
                        .map(|c| c.to_bytes().len())
                        .unwrap_or(0);
                    if collected > 2 * 1024 * 1024 {
                        (
                            StatusCode::PAYLOAD_TOO_LARGE,
                            Json(json!({ "error": "replay cap" })),
                        )
                            .into_response()
                    } else {
                        (StatusCode::OK, Json(json!({ "bytes": collected }))).into_response()
                    }
                }),
            );

        let app = wrap(routes, &default_settings());
        let over_one_mib = vec![b'a'; DEFAULT_REQUEST_BODY_BYTES + 256 * 1024];

        // 1. 50 MiB routes accept > 1 MiB bodies (including `/api/file` and large CRUD/webhooks).
        for (method, uri) in [
            (Method::POST, "/api/file"),
            (Method::POST, "/api/status-page"),
            (Method::PUT, "/api/dashboard/dash-1"),
            (Method::POST, "/api/form/public/share-1/submit"),
            (Method::POST, "/api/notification/email/send"),
            (Method::POST, "/api/github/webhook"),
            (Method::POST, "/api/billing/webhook"),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method(method)
                        .uri(uri)
                        .header(CONTENT_LENGTH, over_one_mib.len().to_string())
                        .body(Body::from(over_one_mib.clone()))?,
                )
                .await?;
            assert_eq!(resp.status(), StatusCode::OK, "uri={uri}");
            let body: Value = serde_json::from_slice(&read_body(resp).await?)?;
            assert_eq!(body["bytes"], json!(over_one_mib.len()), "uri={uri}");
        }

        // 2. Ordinary route `/api/monitor` refuses > 1 MiB with JSON 413 (both with Content-Length
        //    AND chunked without Content-Length).
        let expected_1m = json!({
            "error": "What was sent is larger than the 1\u{a0}MB OneUptime takes in one request to this address, so this did not finish. Try again with less at once."
        });
        for with_content_length in [true, false] {
            let mut builder = HttpRequest::builder()
                .method(Method::POST)
                .uri("/api/monitor");
            if with_content_length {
                builder = builder.header(CONTENT_LENGTH, over_one_mib.len().to_string());
            }
            let resp = app
                .clone()
                .oneshot(builder.body(Body::from(over_one_mib.clone()))?)
                .await?;
            assert_eq!(
                resp.status(),
                StatusCode::PAYLOAD_TOO_LARGE,
                "with_content_length={with_content_length}"
            );
            assert_eq!(
                resp.headers().get(CONNECTION).and_then(|v| v.to_str().ok()),
                Some("close")
            );
            assert!(
                resp.headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|ct| ct.contains("application/json")),
                "413 must be JSON"
            );
            assert!(resp.headers().contains_key(CACHE_CONTROL));
            assert!(resp.headers().contains_key(&HEADER_X_REQUEST_ID));
            let body: Value = serde_json::from_slice(&read_body(resp).await?)?;
            assert_eq!(body, expected_1m);
        }

        // 3. Large route `/api/file` refuses > 50 MiB with JSON 413 naming 50 MB.
        let over_50m = LARGE_REQUEST_BODY_BYTES + 1;
        let resp_50m = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/api/file")
                    .header(CONTENT_LENGTH, over_50m.to_string())
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp_50m.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body_50m: Value = serde_json::from_slice(&read_body(resp_50m).await?)?;
        assert_eq!(
            body_50m,
            json!({
                "error": "What was sent is larger than the 50 MB OneUptime takes in one request, so this did not finish. Try again with less at once, such as a smaller file."
            })
        );

        // 4. Small route `/docs/feedback` keeps its 2 KiB cap even when ordinary limit is raised.
        let raised_app = wrap(
            Router::new().route(
                "/docs/feedback",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            ),
            &HttpSettings {
                body_limit: 10 * 1024 * 1024,
                body_limit_json_values: 500_000,
                hsts: None,
                host: None,
            },
        );
        let resp_small = raised_app
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/docs/feedback")
                    .body(Body::from(vec![b'x'; 3 * 1024]))?,
            )
            .await?;
        assert_eq!(resp_small.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let body_small: Value = serde_json::from_slice(&read_body(resp_small).await?)?;
        assert_eq!(
            body_small,
            json!({
                "error": "What was sent is larger than the 2\u{a0}KB OneUptime takes in one request to this address, so this did not finish. Try again with less at once."
            })
        );

        // 5. Gzipped JSON body on Runner ingest is transparently inflated for `Json<Value>`.
        let gzip_resp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/runner-ingest/job/job-1/result")
                    .header(CONTENT_TYPE, "application/json")
                    .header(CONTENT_ENCODING, "gzip")
                    .body(Body::from(GZIP_OK_JSON))?,
            )
            .await?;
        assert_eq!(gzip_resp.status(), StatusCode::OK);
        let gzip_json: Value = serde_json::from_slice(&read_body(gzip_resp).await?)?;
        assert_eq!(gzip_json, json!({ "ok": true }));

        // 6. Session Replay keeps its own tighter 2 MiB cap (1.5 MiB passes, 2.5 MiB gets replay's own 413).
        let replay_ok = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/telemetry/session-replay/v1/chunk")
                    .header(CONTENT_LENGTH, (1536 * 1024).to_string())
                    .body(Body::from(vec![b'r'; 1536 * 1024]))?,
            )
            .await?;
        assert_eq!(replay_ok.status(), StatusCode::OK);

        let replay_over = app
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/telemetry/session-replay/v1/chunk")
                    .header(CONTENT_LENGTH, (2560 * 1024).to_string())
                    .body(Body::from(vec![b'r'; 2560 * 1024]))?,
            )
            .await?;
        assert_eq!(replay_over.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let replay_body: Value = serde_json::from_slice(&read_body(replay_over).await?)?;
        assert_eq!(replay_body, json!({ "error": "replay cap" }));
        Ok(())
    }

    /// Minimal RFC 1952 gzip encoder using uncompressed DEFLATE stored blocks
    /// (`BTYPE=00`) for test payloads of arbitrary length without external crates.
    fn gzip_stored(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 32);
        // Gzip header: ID1, ID2, CM=deflate, FLG=0, MTIME=0, XFL=0, OS=255
        out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
        let chunks: Vec<&[u8]> = if data.is_empty() {
            vec![&[]]
        } else {
            data.chunks(65_535).collect()
        };
        for (idx, chunk) in chunks.iter().enumerate() {
            let bfinal = u8::from(idx + 1 == chunks.len());
            out.push(bfinal); // BFINAL + BTYPE=00 (stored)
            let len = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        // Standard IEEE CRC32
        let mut crc: u32 = 0xffff_ffff;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        out.extend_from_slice(&(!crc).to_le_bytes());
        let isize_val = u32::try_from(data.len() % (1usize << 32)).unwrap_or(0);
        out.extend_from_slice(&isize_val.to_le_bytes());
        out
    }

    /// serde_json reads the text under this key as JSON of its own: of values that nobody counted,
    /// and as many levels deep again. The thread has room for far more levels than that.
    #[test]
    fn a_body_that_hides_values_from_the_count_never_reaches_its_route() -> TestResult {
        const KEY: &str = "$serde_json::private::RawValue";
        let nested = |inside: &str| format!("{}{inside}{}", "[".repeat(100), "]".repeat(100));
        let deep = nested(&json!({ KEY: nested("") }).to_string());
        let many = format!("[{}0]", "0,".repeat(DEFAULT_REQUEST_BODY_JSON_VALUES));
        let bodies = [deep, json!({ KEY: many }).to_string()];

        let ask = |body: String| async move {
            let reached = Arc::new(AtomicBool::new(false));
            let is_reached = Arc::clone(&reached);
            let route = post(move |Json(_): Json<Value>| async move {
                is_reached.store(true, Ordering::Relaxed);
            });
            let app = wrap(
                Router::new().route("/api/status-page", route),
                &default_settings(),
            );
            let request = HttpRequest::post("/api/status-page")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))?;
            let answer = app.oneshot(request).await?;
            let status = answer.status();
            let said = String::from_utf8(read_body(answer).await?)?;
            Ok::<_, Box<dyn std::error::Error>>((status, said, reached.load(Ordering::Relaxed)))
        };
        let asked = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().build()?;
                let answers = bodies.map(|body| runtime.block_on(ask(body)));
                Ok::<_, std::io::Error>(answers.map(|answer| answer.map_err(|err| err.to_string())))
            })?;
        for answer in asked.join().map_err(|_| "a body was not answered")?? {
            let (status, said, is_reached) = answer?;
            assert!(!is_reached, "{status} {said}");
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{said}");
            assert!(said.contains(KEY), "{said}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn agent_ingest_routes_inflate_gzip_bodies_over_1kib_and_allow_large_payloads(
    ) -> TestResult {
        let routes = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/result",
                post(
                    |Path(id): Path<String>, Json(val): Json<Value>| async move {
                        Json(json!({ "id": id, "len": val["output"].as_str().map(str::len) }))
                    },
                ),
            )
            .route(
                "/resource-ai-agent-ingest/job/{id}/result",
                post(
                    |Path(id): Path<String>, Json(val): Json<Value>| async move {
                        Json(json!({ "id": id, "len": val["output"].as_str().map(str::len) }))
                    },
                ),
            )
            .route(
                "/host-ai-agent-ingest/job/{id}/result",
                post(
                    |Path(id): Path<String>, Json(val): Json<Value>| async move {
                        Json(json!({ "id": id, "len": val["output"].as_str().map(str::len) }))
                    },
                ),
            )
            .route(
                "/host-ai-agent-ingest/job/{id}/heartbeat",
                post(|body: Bytes| async move { Json(json!({ "bytes": body.len() })) }),
            );

        let app = wrap(routes, &default_settings());
        let payload_text = "k".repeat(2_048);
        let raw_json = serde_json::to_vec(&json!({ "output": payload_text }))?;
        assert!(raw_json.len() > 1024);
        let compressed = gzip_stored(&raw_json);

        for (uri, expected_id) in [
            (
                "/kubernetes-ai-agent-ingest/job/K8sJob_1/result",
                "K8sJob_1",
            ),
            ("/resource-ai-agent-ingest/job/ResJob_2/result", "ResJob_2"),
            ("/host-ai-agent-ingest/job/HostJob_3/result", "HostJob_3"),
            ("/Host-AI-Agent-Ingest/Job/HostCase_4/Result/", "HostCase_4"),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method(Method::POST)
                        .uri(uri)
                        .header(CONTENT_TYPE, "application/json")
                        .header(CONTENT_ENCODING, "gzip")
                        .body(Body::from(compressed.clone()))?,
                )
                .await?;
            assert_eq!(resp.status(), StatusCode::OK, "uri={uri}");
            let body: Value = serde_json::from_slice(&read_body(resp).await?)?;
            assert_eq!(
                body,
                json!({ "id": expected_id, "len": 2_048 }),
                "uri={uri}"
            );
        }

        // `/host-ai-agent-ingest/*` receives the 50 MiB large route cap (> 1 MiB passes).
        let over_one_mib = vec![b'h'; DEFAULT_REQUEST_BODY_BYTES + 128 * 1024];
        let large_resp = app
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/host-ai-agent-ingest/job/HostJob_5/heartbeat")
                    .header(CONTENT_LENGTH, over_one_mib.len().to_string())
                    .body(Body::from(over_one_mib.clone()))?,
            )
            .await?;
        assert_eq!(large_resp.status(), StatusCode::OK);
        let large_body: Value = serde_json::from_slice(&read_body(large_resp).await?)?;
        assert_eq!(large_body, json!({ "bytes": over_one_mib.len() }));
        Ok(())
    }

    /// A folder of the docs' own files is served at its address with a slash, which it redirects
    /// to: with the slash taken off again a browser went round in circles (#16897). Every other
    /// address of the docs and the API reference is found with a slash and without.
    #[tokio::test]
    async fn a_docs_folder_keeps_its_slash_and_every_other_address_loses_it() -> TestResult {
        for (asked, routed) in [
            ("/docs/static/guide/", "/docs/static/guide/"),
            ("/docs/static/guide", "/docs/static/guide"),
            (
                "/docs/static/images/screens/",
                "/docs/static/images/screens/",
            ),
            ("/docs/static/", "/docs/static"),
            ("/docs/static//", "/docs/static"),
            ("/docs/", "/docs"),
            ("/docs/fr/", "/docs/fr"),
            ("/docs/llms.txt/", "/docs/llms.txt"),
            ("/reference/", "/reference"),
            ("/reference/en/introduction/", "/reference/en/introduction"),
            ("/reference/static/", "/reference/static"),
            ("//", "/"),
        ] {
            assert_eq!(normalize_path(asked), routed, "{asked}");
        }

        let tmp = tempfile::tempdir()?;
        let static_dir = tmp.path().join("static");
        std::fs::create_dir_all(static_dir.join("guide"))?;
        std::fs::write(
            static_dir.join("guide").join("index.html"),
            b"<html><body>Guide Index</body></html>",
        )?;
        let docs_engine = DocsEngine::new(
            "https://oneuptime.example",
            Vec::new(),
            DocsContentStore {
                content_root: None,
                static_root: Some(static_dir),
                memory_pages: HashMap::new(),
            },
            DocsPlaceholderContext::default(),
            DocsScreenManifest::default(),
            HashMap::new(),
        );
        let app = wrap(Arc::new(docs_engine).into_router(), &default_settings());

        let redirect_resp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/docs/static/guide")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(redirect_resp.status(), StatusCode::MOVED_PERMANENTLY);
        assert_eq!(
            redirect_resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/docs/static/guide/")
        );

        let index_resp = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/docs/static/guide/")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(index_resp.status(), StatusCode::OK);
        let html = String::from_utf8(read_body(index_resp).await?)?;
        assert!(html.contains("Guide Index"), "{html}");
        Ok(())
    }

    /// Regression for #21764: requests with doubled slashes (e.g. `https://host/` + `/otlp/v1/logs`)
    /// reach the same route as single-slash requests without redirecting POST bodies.
    #[tokio::test]
    async fn doubled_slashes_reach_the_same_route_without_redirect() -> TestResult {
        for (asked, expected) in [
            ("//otlp/v1/logs", "/otlp/v1/logs"),
            ("//syslog/v1/logs", "/syslog/v1/logs"),
            ("/api//monitor/get-list", "/api/monitor/get-list"),
            ("/probe-ingest//register", "/probe-ingest/register"),
            (
                "/workflow//trigger/Secret_Key",
                "/workflow/trigger/Secret_Key",
            ),
            ("///API///Monitor///Get-List///", "/api/monitor/get-list"),
            ("/docs/static/guide//", "/docs/static/guide/"),
            ("///", "/"),
        ] {
            assert_eq!(normalize_path(asked), expected, "{asked}");
        }

        async fn echo(request: HttpRequest<Body>) -> Result<Json<Value>, StatusCode> {
            let (parts, body) = request.into_parts();
            let bytes = body.collect().await.map_err(|_| StatusCode::BAD_REQUEST)?;
            Ok(Json(json!({
                "uri": parts.uri.to_string(),
                "body": String::from_utf8_lossy(&bytes.to_bytes()),
            })))
        }

        let routes = Router::new()
            .route("/otlp/v1/logs", post(echo))
            .route("/syslog/v1/logs", post(echo))
            .route("/api/monitor/get-list", post(echo))
            .route("/probe-ingest/register", post(echo))
            .route("/workflow/trigger/{key}", post(echo));
        let app = wrap(routes, &default_settings());

        for (sent_uri, expected_uri) in [
            ("//otlp/v1/logs", "/otlp/v1/logs"),
            (
                "//otlp/v1/logs?src=https://a/b",
                "/otlp/v1/logs?src=https://a/b",
            ),
            ("//syslog/v1/logs", "/syslog/v1/logs"),
            ("/api//monitor/get-list", "/api/monitor/get-list"),
            ("/probe-ingest//register", "/probe-ingest/register"),
            ("/workflow//trigger/Key_AbC", "/workflow/trigger/Key_AbC"),
        ] {
            let req = HttpRequest::builder()
                .method(Method::POST)
                .uri(sent_uri)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"ping":1}"#))?;
            let resp = app.clone().oneshot(req).await?;
            assert_eq!(resp.status(), StatusCode::OK, "{sent_uri}");
            let body: Value = serde_json::from_slice(&read_body(resp).await?)?;
            assert_eq!(
                body,
                json!({ "uri": expected_uri, "body": r#"{"ping":1}"# }),
                "{sent_uri}"
            );
        }
        Ok(())
    }

    /// What a signed-in person's browser may do with its cookies: all that OneUptime's own pages ask
    /// of it, behind any proxy, and nothing that changes something, or listens, for another site's.
    #[tokio::test]
    async fn the_cookies_of_who_is_signed_in_work_for_our_own_pages_alone() -> TestResult {
        async fn echo(Json(body): Json<Value>) -> Json<Value> {
            Json(body)
        }
        let routes = Router::new()
            .route("/api/incident/get-list", post(echo))
            .route(
                "/api/user-notification-log-timeline/acknowledge/{id}",
                post(echo),
            )
            .route(
                "/realtime/socket",
                axum::routing::get(|| async { "listening" }),
            );
        let app = wrap(routes, &default_settings());

        const LIST: &str = "POST /api/incident/get-list";
        const ACKNOWLEDGE: &str = "POST /api/user-notification-log-timeline/acknowledge/1";
        const LISTEN: &str = "GET /realtime/socket";
        const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");
        const JSON: (&str, &str) = ("content-type", "application/json");
        const SIGNED_IN: (&str, &str) = ("cookie", "theme=dark; user-token=a.session.token");
        const OURS: (&str, &str) = ("sec-fetch-site", "same-origin");
        const SIBLING: (&str, &str) = ("sec-fetch-site", "same-site");
        const SOCKET: (&str, &str) = ("upgrade", "websocket");
        // What the browser answers the password prompt of a proxy in front of OneUptime with, for
        // the page of any site.
        const PROXY_PASSWORD: (&str, &str) = ("authorization", "Basic dXNlcjpwYXNzd29yZA==");
        // What is asked, of which route, with which headers, and what the answer is.
        type Asked<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)], StatusCode);
        let cases: [Asked; 14] = [
            (
                "our page behind a proxy that writes its own Host",
                LIST,
                &[JSON, SIGNED_IN, OURS, ("host", "localhost")],
                StatusCode::OK,
            ),
            (
                "our page over plain HTTP behind such a proxy, where browsers say nothing",
                LIST,
                &[
                    JSON,
                    SIGNED_IN,
                    ("host", "backend.internal"),
                    ("origin", "http://oneuptime.example.com"),
                ],
                StatusCode::OK,
            ),
            (
                "a sibling site's page",
                LIST,
                &[JSON, SIGNED_IN, SIBLING],
                StatusCode::FORBIDDEN,
            ),
            (
                "a sibling site's page, with nobody signed in",
                LIST,
                &[JSON, SIBLING],
                StatusCode::OK,
            ),
            (
                "a sibling site's page with a key of its own",
                LIST,
                &[JSON, SIGNED_IN, SIBLING, ("apikey", "a-key")],
                StatusCode::OK,
            ),
            (
                "our page behind a proxy that asks for a password",
                LIST,
                &[JSON, SIGNED_IN, OURS, PROXY_PASSWORD],
                StatusCode::OK,
            ),
            (
                "a sibling site's page, with OneUptime behind such a proxy",
                LIST,
                &[JSON, SIGNED_IN, SIBLING, PROXY_PASSWORD],
                StatusCode::FORBIDDEN,
            ),
            (
                "the button on the page behind an email's link, which hides where it is",
                ACKNOWLEDGE,
                &[FORM, SIGNED_IN, OURS, ("origin", "null")],
                StatusCode::OK,
            ),
            (
                "that button over plain HTTP",
                ACKNOWLEDGE,
                &[FORM, SIGNED_IN, ("origin", "null")],
                StatusCode::OK,
            ),
            (
                "our page's socket",
                LISTEN,
                &[SOCKET, SIGNED_IN, OURS, ("host", "localhost")],
                StatusCode::OK,
            ),
            (
                "a sibling site's socket",
                LISTEN,
                &[SOCKET, SIGNED_IN, SIBLING],
                StatusCode::FORBIDDEN,
            ),
            (
                "a sibling site's socket, in a browser that does not say so",
                LISTEN,
                &[
                    ("upgrade", "h2c, WebSocket"),
                    SIGNED_IN,
                    ("origin", "https://status.example.com"),
                ],
                StatusCode::FORBIDDEN,
            ),
            (
                "a sibling site's socket, with nobody signed in",
                LISTEN,
                &[SOCKET, SIBLING],
                StatusCode::OK,
            ),
            (
                "a link on a sibling site",
                LISTEN,
                &[SIGNED_IN, SIBLING],
                StatusCode::OK,
            ),
        ];

        for (what, asked, sent, expected) in cases {
            let (method, path) = asked.split_once(' ').ok_or("no path")?;
            let mut request = HttpRequest::builder().method(method).uri(path);
            if !sent.iter().any(|(name, _)| *name == "host") {
                request = request.header("host", "oneuptime.example.com");
            }
            for (name, value) in sent {
                request = request.header(*name, *value);
            }
            let body = if sent.contains(&FORM) {
                Body::from("token=a.link.token")
            } else {
                Body::from(r#"{"token":"a.link.token"}"#)
            };
            let response = app.clone().oneshot(request.body(body)?).await?;
            assert_eq!(response.status(), expected, "{what}");
            if method == "POST" && expected == StatusCode::OK {
                let read: Value = serde_json::from_slice(&read_body(response).await?)?;
                assert_eq!(read, json!({ "token": "a.link.token" }), "{what}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn cookie_csrf_guard_blocks_same_site_and_form_csrf_and_sets_security_headers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        async fn ok_json(Json(v): Json<Value>) -> Json<Value> {
            Json(v)
        }
        async fn ok_text() -> &'static str {
            "ok"
        }

        let routes = Router::new()
            .route("/api/admin/email/send-to-all-users", post(ok_json))
            .route("/idp-login/proj/provider", post(ok_text))
            .route("/dashboard/123", axum::routing::get(ok_text))
            .route("/status-page/123", axum::routing::get(ok_text))
            .route(
                "/worker/inspect/queue/sec/api/queues",
                axum::routing::get(ok_text),
            );
        let app = wrap(routes, &default_settings());

        // 1. Sibling subdomain same-site POST with user-token cookie is blocked with 403.
        let req = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/admin/email/send-to-all-users")
            .header("host", "oneuptime.example.com")
            .header("origin", "https://status.example.com")
            .header("sec-fetch-site", "same-site")
            .header("cookie", "user-token=sess-jwt")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"subject":"hi"}"#))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 2. Same-origin HTML form-encoded POST with user-token cookie is NOT rewritten to JSON (415/400).
        let req = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/admin/email/send-to-all-users")
            .header("host", "oneuptime.example.com")
            .header("origin", "https://oneuptime.example.com")
            .header("sec-fetch-site", "same-origin")
            .header("cookie", "user-token=sess-jwt")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("subject=hi"))?;
        let resp = app.clone().oneshot(req).await?;
        assert_ne!(resp.status(), StatusCode::OK);

        // 3. Same-origin JSON POST with user-token cookie succeeds.
        let req = HttpRequest::builder()
            .method(Method::POST)
            .uri("/api/admin/email/send-to-all-users")
            .header("host", "oneuptime.example.com")
            .header("origin", "https://oneuptime.example.com")
            .header("sec-fetch-site", "same-origin")
            .header("cookie", "user-token=sess-jwt")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"subject":"hi"}"#))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // 4. Cross-origin SAML ACS POST remains exempted even if browser carries user-token cookie.
        let req = HttpRequest::builder()
            .method(Method::POST)
            .uri("/idp-login/proj/provider")
            .header("host", "oneuptime.example.com")
            .header("origin", "https://idp.okta.com")
            .header("sec-fetch-site", "cross-site")
            .header("cookie", "user-token=sess-jwt")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("SAMLResponse=abc"))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // 5. Security headers: /dashboard gets X-Frame-Options: DENY, frame-ancestors 'none', Referrer-Policy: no-referrer.
        let req = HttpRequest::builder()
            .method(Method::GET)
            .uri("/dashboard/123")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(
            resp.headers()
                .get(X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            resp.headers()
                .get(CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("frame-ancestors 'none'")
        );
        assert_eq!(
            resp.headers()
                .get(REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );

        // 6. Embeddable /status-page does NOT get forced X-Frame-Options: DENY.
        let req = HttpRequest::builder()
            .method(Method::GET)
            .uri("/status-page/123")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert!(resp.headers().get(X_FRAME_OPTIONS).is_none());

        // 7. Queue inspector API does NOT receive wildcard Access-Control-Allow-Origin: *.
        let req = HttpRequest::builder()
            .method(Method::GET)
            .uri("/worker/inspect/queue/sec/api/queues")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert!(resp.headers().get("access-control-allow-origin").is_none());
        Ok(())
    }
}
