//! HTTP/HTTPS virtual-host ingress routing, `X-Request-Id` propagation, Referer
//! redaction, credential no-log matching, complete body-limit & path-rewrite table,
//! status-page micro-cache, immutable static asset cache, per-IP edge rate limiter,
//! and precompressed asset serving (`#13756`).

use crate::tls::normalize_hostname;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use flate2::write::GzEncoder;
use flate2::Compression;
use moka::future::Cache as FutureCache;
use ou_cache::record_moka_eviction;
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
use parking_lot::Mutex;
use rand::RngCore;
use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex as AsyncMutex;

/// 1 MiB body cap (MQTT WebSocket).
pub const BODY_LIMIT_1_MIB: usize = 1024 * 1024;
/// 4 MiB body cap (OTLP / telemetry ingest tier).
pub const BODY_LIMIT_4_MIB: usize = 4 * 1024 * 1024;
/// 16 MiB body cap (Pyroscope profiling ingest).
pub const BODY_LIMIT_16_MIB: usize = 16 * 1024 * 1024;
/// 50 MiB body cap (probe / app tier).
pub const BODY_LIMIT_50_MIB: usize = 50 * 1024 * 1024;

/// Status-page micro-cache maximum weight in bytes (`256 MiB`).
pub const STATUS_PAGE_MICRO_CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Status-page micro-cache idle eviction window (`5m`).
pub const STATUS_PAGE_MICRO_CACHE_IDLE: Duration = Duration::from_secs(300);

/// Immutable hashed static asset cache maximum weight (`512 MiB`).
pub const STATIC_ASSET_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// Immutable hashed static asset cache TTL (`7d`).
pub const STATIC_ASSET_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

/// Default per-IP edge rate limit (`60 req/s`).
pub const DEFAULT_EDGE_RATE_LIMIT_RPS: f64 = 60.0;
/// Default per-IP edge burst size (`120`).
pub const DEFAULT_EDGE_RATE_LIMIT_BURST: f64 = 120.0;

/// Minimum body length in bytes for on-the-fly gzip compression fallback (`1000 B`).
pub const GZIP_MIN_LENGTH_BYTES: usize = 1000;

/// Cookie name pinning long-polling `/realtime` sessions to an App replica.
pub const REALTIME_ROUTE_COOKIE: &str = "oneuptime_realtime_route";

/// `X-Request-Id` header name.
pub static HEADER_X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
/// `X-Cache-Status` header name.
pub static HEADER_X_CACHE_STATUS: HeaderName = HeaderName::from_static("x-cache-status");
/// `X-Forwarded-Proto` header name.
pub static HEADER_X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");

// ============================================================================
// Virtual-Host Matching, Request-Id, Forwarded-Proto, Referer & No-Log Rules
// ============================================================================

/// Returns `true` if `host_header` matches the primary virtual host (`localhost`,
/// `ingress`, or normalized `configured_host`).
pub fn is_primary_host(host_header: Option<&str>, configured_host: &str) -> bool {
    let Some(raw) = host_header else {
        return true;
    };
    let normalized = normalize_hostname(raw);
    if normalized.is_empty() || normalized == "localhost" || normalized == "ingress" {
        return true;
    }
    let primary = normalize_hostname(configured_host);
    !primary.is_empty() && normalized == primary
}

/// Validates an inbound `X-Request-Id` against `^[0-9A-Fa-f]{8}[0-9A-Za-z._:-]{0,120}$`.
pub fn is_valid_request_id(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    if bytes.len() < 8 || bytes.len() > 128 {
        return false;
    }
    if !bytes[..8].iter().all(u8::is_ascii_hexdigit) {
        return false;
    }
    bytes[8..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Generates a random 32-character lowercase hexadecimal request ID.
pub fn generate_request_id() -> String {
    let mut raw = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut raw);
    hex::encode(raw)
}

/// Accepts `inbound` if valid, else generates a fresh 32-char lowercase hex ID.
pub fn resolve_request_id(inbound: Option<&str>) -> String {
    match inbound.map(str::trim) {
        Some(v) if is_valid_request_id(v) => v.to_string(),
        _ => generate_request_id(),
    }
}

/// Computes upgrade-only `X-Forwarded-Proto`: preserves `"https"` when inbound starts with
/// `https` (case-insensitive), else returns the local listener scheme. Never downgrades `https -> http`.
pub fn resolve_forwarded_proto(inbound: Option<&str>, listener_is_tls: bool) -> &'static str {
    if inbound
        .map(str::trim)
        .is_some_and(|v| v.len() >= 5 && v[..5].eq_ignore_ascii_case("https"))
    {
        return "https";
    }
    if listener_is_tls {
        "https"
    } else {
        "http"
    }
}

/// Redacts the query of a `Referer` that carries a `pageToken=` or `token=` parameter, its name
/// in any case, before it is logged: nginx.conf's `$oneuptime_logged_referer` map
/// (`~*^(?<oneuptime_referer_base>[^?]+)\?(?:[^&]*&)*(?:pageToken|token)=`). Unlike the map,
/// whose base is one character at least, a Referer that is only a query is redacted too: it
/// carries the same token.
pub fn redact_referer(referer: &str) -> String {
    let Some(q_idx) = referer.find('?') else {
        return referer.to_string();
    };
    let query = &referer[q_idx + 1..];
    let has_secret_param = query.split('&').any(|pair| {
        pair.split_once('=').is_some_and(|(key, _)| {
            key.eq_ignore_ascii_case("pageToken") || key.eq_ignore_ascii_case("token")
        })
    });
    if has_secret_param {
        format!("{}?[REDACTED]", &referer[..q_idx])
    } else {
        referer.to_string()
    }
}

/// Returns `true` if `path` is a credential-bearing URL that MUST NOT be written to access logs
/// or spooled to disk.
pub fn is_no_log_credential_url(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/") else {
        return false;
    };
    if let Some(sub) = rest.strip_prefix("on-call-calendar/") {
        return sub.starts_with("user/")
            || sub.starts_with("schedule/")
            || sub.starts_with("project/");
    }
    if rest.starts_with("scheduled-maintenance-calendar/project/") {
        return true;
    }
    if rest.starts_with("blocklist-feed/") {
        return true;
    }
    if let Some(sub) = rest.strip_prefix("user-notification-log-timeline/") {
        return sub.starts_with("acknowledge-page/")
            || sub.starts_with("acknowledge/")
            || sub.starts_with("pass-on-page/")
            || sub.starts_with("call/gather-input/");
    }
    rest.starts_with("custom-notification-channel/page/")
}

// ============================================================================
// Complete Ingress Routing, Rewrite & Body-Limit Table
// ============================================================================

/// Upstream backend target chosen by the ingress router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamTarget {
    /// Core OneUptime App backend (`/api`, `/identity`, `/realtime`, etc.).
    App,
    /// Telemetry / Probe Ingest backend.
    Ingest,
    /// Marketing site (`ou-home`).
    Home,
    /// Built-in static SPA host (`spa.rs`).
    Spa,
    /// Built-in Docs engine (`docs.rs`).
    Docs,
    /// Built-in APIReference engine (`api_reference.rs`).
    ApiReference,
    /// Built-in ACME HTTP-01 challenge responder.
    AcmeChallenge,
    /// Built-in loopback-only `/nginx_status` metrics endpoint.
    NginxStatus,
    /// Built-in `/install` script host.
    Install,
}

/// `/realtime` sticky-session vs stateless WebSocket routing policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RealtimeRouting {
    /// Pure WebSocket connect (`transport=websocket` with empty `sid`): route to any replica.
    AnyReplica,
    /// Polling or WS upgrade of polling session: pin to replica in `oneuptime_realtime_route`.
    StickyReplica {
        /// Existing route cookie value if present.
        cookie_value: Option<String>,
        /// `Set-Cookie` directive template when pinning a replica.
        set_cookie_attrs: &'static str,
    },
}

/// nginx's `$arg_<name>`: the value of the first `name=` argument in `query`, its name matched
/// in any case; `""` where there is none.
fn nginx_query_arg<'a>(query: &'a str, name: &str) -> &'a str {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map_or("", |(_, value)| value)
}

/// Evaluates `/realtime` routing affinity from URI query and `Cookie` header, as
/// `map "$arg_transport:$arg_sid" $realtime_backend` does: `"websocket:"` - compared in any
/// case, as a map compares - goes to any replica.
pub fn classify_realtime_routing(uri: &Uri, headers: &HeaderMap) -> RealtimeRouting {
    let query = uri.query().unwrap_or("");
    if nginx_query_arg(query, "transport").eq_ignore_ascii_case("websocket")
        && nginx_query_arg(query, "sid").is_empty()
    {
        return RealtimeRouting::AnyReplica;
    }
    let cookie_value = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.split(';').find_map(|part| {
                let (k, v) = part.trim().split_once('=')?;
                (k.trim() == REALTIME_ROUTE_COOKIE && !v.trim().is_empty())
                    .then(|| v.trim().to_string())
            })
        });
    RealtimeRouting::StickyReplica {
        cookie_value,
        set_cookie_attrs: "Path=/realtime; HttpOnly; SameSite=Lax",
    }
}

/// Full ingress classification & rewrite decision for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngressRouteDecision {
    /// Target service/handler.
    pub target: UpstreamTarget,
    /// Rewritten path forwarded upstream (without query string).
    pub rewritten_path: String,
    /// Maximum allowed request body size in bytes.
    pub max_body_bytes: usize,
    /// Read/send timeout for the upstream request.
    pub timeout: Duration,
    /// Whether this route belongs to the ingest access-log toggle (`NGINX_INGEST_ACCESS_LOG`).
    pub is_ingest_tier: bool,
    /// Whether access logging must be completely suppressed (credential URLs).
    pub suppress_access_log: bool,
    /// Whether response buffering must be disabled (SSE / `/mcp` / WebSocket).
    pub unbuffered: bool,
    /// Whether an HTTP-to-HTTPS `301` redirect should be issued before routing.
    pub redirect_to_https: bool,
}

/// How long `/realtime`'s and `/mqtt`'s WebSockets may sit idle: nginx's
/// `proxy_read_timeout 300s` and `proxy_send_timeout 300s` there, well past its 60s default,
/// for a Socket.IO connection or a device's sparse MQTT keepalive.
const LONG_LIVED_SOCKET_TIMEOUT: Duration = Duration::from_secs(300);

fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    if prefix.ends_with('/') || prefix.ends_with('.') {
        path.starts_with(prefix)
    } else {
        path == prefix || path.starts_with(&format!("{prefix}/"))
    }
}

fn rewrite_prefix(path: &str, from: &str, to: &str) -> Option<String> {
    path.strip_prefix(from).map(|rest| format!("{to}{rest}"))
}

/// Checks whether a request on the cleartext OTLP gRPC (`h2c`, port `4317`) listener is permitted.
/// Accepts ONLY `/opentelemetry.proto.collector.*` with a `4 MiB` cap and `120s` timeout.
pub fn classify_otlp_grpc_h2c_route(path: &str) -> Option<IngressRouteDecision> {
    if !path.starts_with("/opentelemetry.proto.collector.") {
        return None;
    }
    Some(IngressRouteDecision {
        target: UpstreamTarget::Ingest,
        rewritten_path: path.to_string(),
        max_body_bytes: BODY_LIMIT_4_MIB,
        timeout: Duration::from_secs(120),
        is_ingest_tier: true,
        suppress_access_log: false,
        unbuffered: true,
        redirect_to_https: false,
    })
}

/// Classifies an HTTP or HTTPS request across Primary Host and Custom-Domain virtual hosts,
/// computing exact rewrites, body limits, timeouts, no-log rules, and HTTPS redirects.
pub fn classify_ingress_route(
    path: &str,
    is_primary: bool,
    is_tls: bool,
    billing_enabled: bool,
) -> IngressRouteDecision {
    let suppress_access_log = is_no_log_credential_url(path);

    // 1. ACME HTTP-01 challenge — NEVER redirected to HTTPS even when BILLING_ENABLED=true!
    if path.starts_with("/.well-known/acme-challenge/") || path == "/.well-known/acme-challenge" {
        return IngressRouteDecision {
            target: UpstreamTarget::AcmeChallenge,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log: false,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 2. Custom-domain HTTP (port 7849) redirects 301 to HTTPS when BILLING_ENABLED=true,
    //    except /.well-known/* (which stays plaintext). nginx's HTTP server leaves a few of its
    //    locations out of the redirect (/status-page-api/, /public-dashboard, the form's CNAME
    //    check, ...); a status page's API is not sent in the clear here.
    if !is_primary && !is_tls && billing_enabled && !path_matches_prefix(path, "/.well-known") {
        return IngressRouteDecision {
            target: UpstreamTarget::Spa,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: true,
        };
    }

    // 3. Loopback-only /nginx_status
    if path == "/nginx_status" {
        return IngressRouteDecision {
            target: UpstreamTarget::NginxStatus,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(10),
            is_ingest_tier: false,
            suppress_access_log: false,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 4. Shared ingest routes valid on BOTH primary host and custom domains
    if path_matches_prefix(path, "/otlp") || path_matches_prefix(path, "/telemetry") {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_4_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path_matches_prefix(path, "/probe-ingest")
        || path_matches_prefix(path, "/ingestor")
        || path_matches_prefix(path, "/incoming-request-ingest")
    {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 5. Well-known endpoints
    if path == "/.well-known/oauth-authorization-server"
        || path.starts_with("/.well-known/oauth-authorization-server/")
        || path == "/.well-known/oauth-protected-resource"
        || path.starts_with("/.well-known/oauth-protected-resource/")
    {
        return IngressRouteDecision {
            target: UpstreamTarget::App,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path == "/.well-known/assetlinks.json" {
        return IngressRouteDecision {
            target: UpstreamTarget::Home,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if !is_primary {
        if let Some(rest) = path.strip_prefix("/.well-known") {
            return IngressRouteDecision {
                target: UpstreamTarget::App,
                rewritten_path: format!("/api/status-page/.well-known{rest}"),
                max_body_bytes: BODY_LIMIT_50_MIB,
                timeout: Duration::from_secs(60),
                is_ingest_tier: false,
                suppress_access_log,
                unbuffered: false,
                redirect_to_https: false,
            };
        }
    }

    // 6. Ingest 4 MiB tier
    if path.starts_with("/opentelemetry.proto.collector.") {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_4_MIB,
            timeout: Duration::from_secs(120),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: true,
            redirect_to_https: false,
        };
    }
    if path.starts_with("/opamp/")
        || path_matches_prefix(path, "/security-events")
        || path_matches_prefix(path, "/session-replay")
        || path_matches_prefix(path, "/services/collector")
    {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_4_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 7. Ingest 16 MiB tier
    if path_matches_prefix(path, "/pyroscope") {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_16_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 8. Ingest 50 MiB tier (+ rewrites)
    if let Some(rewritten) = rewrite_prefix(path, "/fluentd/logs", "/fluentd/v1/logs") {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: rewritten,
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if let Some(rewritten) = rewrite_prefix(path, "/heartbeat", "/incoming-request") {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: rewritten,
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path_matches_prefix(path, "/kubernetes-cost")
        || path_matches_prefix(path, "/source-maps")
        || path_matches_prefix(path, "/dsyms")
        || path_matches_prefix(path, "/syslog/v1/logs")
        || path_matches_prefix(path, "/server-monitor")
    {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 9. Ingest 1 MiB MQTT WebSocket, idle up to nginx's `proxy_read_timeout 300s`
    if path_matches_prefix(path, "/mqtt") {
        return IngressRouteDecision {
            target: UpstreamTarget::Ingest,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: LONG_LIVED_SOCKET_TIMEOUT,
            is_ingest_tier: true,
            suppress_access_log,
            unbuffered: true,
            redirect_to_https: false,
        };
    }

    // 10. App-tier rewrites
    let app_rewrites: &[(&str, &str)] = &[
        ("/status-page-api/", "/api/status-page/"),
        ("/status-page-sso-api/", "/api/identity/status-page-sso/"),
        ("/status-page-oidc-api/", "/api/identity/status-page-oidc/"),
        ("/status-page-identity-api/", "/api/identity/status-page/"),
        ("/public-dashboard-api/", "/api/dashboard/"),
        ("/l/", "/api/short-link/redirect-to-shortlink/"),
        ("/file", "/api/file"),
        ("/identity", "/api/identity"),
        ("/notification", "/api/notification"),
        ("/workers", "/api/workers"),
    ];
    let app_rewrite = app_rewrites
        .iter()
        .filter(|(from, _)| path_matches_prefix(path, from))
        .find_map(|&(from, to)| rewrite_prefix(path, from, to));
    if let Some(rewritten) = app_rewrite {
        return IngressRouteDecision {
            target: UpstreamTarget::App,
            rewritten_path: rewritten,
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(60),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 11. /mcp unbuffered SSE (120s timeout)
    if path_matches_prefix(path, "/mcp") {
        return IngressRouteDecision {
            target: UpstreamTarget::App,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: Duration::from_secs(120),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: true,
            redirect_to_https: false,
        };
    }

    // 12. Direct App-tier 50 MiB routes
    const APP_PREFIXES: &[&str] = &[
        "/api",
        "/realtime",
        "/analytics-api",
        "/incoming-email",
        "/workflow",
        "/runbook",
        "/runner-ingest",
        "/runbook-agent-ingest",
        "/kubernetes-ai-agent-ingest",
        "/resource-ai-agent-ingest",
    ];
    if APP_PREFIXES.iter().any(|&p| path_matches_prefix(path, p)) {
        let is_realtime = path_matches_prefix(path, "/realtime");
        return IngressRouteDecision {
            target: UpstreamTarget::App,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_50_MIB,
            timeout: if is_realtime {
                LONG_LIVED_SOCKET_TIMEOUT
            } else {
                Duration::from_secs(60)
            },
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: is_realtime,
            redirect_to_https: false,
        };
    }

    // 13. Sitemap rewrites & Docs / APIReference / Install mounts
    if path == "/sitemap-docs.xml" {
        return IngressRouteDecision {
            target: UpstreamTarget::Docs,
            rewritten_path: "/docs/sitemap.xml".to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path == "/sitemap-reference.xml" {
        return IngressRouteDecision {
            target: UpstreamTarget::ApiReference,
            rewritten_path: "/reference/sitemap.xml".to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path_matches_prefix(path, "/docs") {
        return IngressRouteDecision {
            target: UpstreamTarget::Docs,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path_matches_prefix(path, "/reference") {
        return IngressRouteDecision {
            target: UpstreamTarget::ApiReference,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }
    if path_matches_prefix(path, "/install") {
        return IngressRouteDecision {
            target: UpstreamTarget::Install,
            rewritten_path: path.to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 14. Primary host `/` dispatches to Home when billing_enabled=true, else Dashboard SPA
    if is_primary && path == "/" && billing_enabled {
        return IngressRouteDecision {
            target: UpstreamTarget::Home,
            rewritten_path: "/".to_string(),
            max_body_bytes: BODY_LIMIT_1_MIB,
            timeout: Duration::from_secs(30),
            is_ingest_tier: false,
            suppress_access_log,
            unbuffered: false,
            redirect_to_https: false,
        };
    }

    // 15. Default SPA host (accounts, dashboard, admin, status-page, public-dashboard, custom-domain)
    IngressRouteDecision {
        target: UpstreamTarget::Spa,
        rewritten_path: path.to_string(),
        max_body_bytes: BODY_LIMIT_50_MIB,
        timeout: Duration::from_secs(60),
        is_ingest_tier: false,
        suppress_access_log,
        unbuffered: false,
        redirect_to_https: false,
    }
}

/// Loopback-only `/nginx_status` handler (`127.0.0.1` / `::1` -> `200`, else `403`).
#[derive(Debug, Default)]
pub struct IngressMetrics {
    /// Active concurrent connections.
    pub active_connections: AtomicU64,
    /// Total accepted connections.
    pub accepts: AtomicU64,
    /// Total handled requests.
    pub requests: AtomicU64,
}

impl IngressMetrics {
    /// Answers `GET /nginx_status` only for loopback peers; returns `403` otherwise.
    pub fn nginx_status_response(&self, peer_ip: IpAddr) -> Response {
        if !peer_ip.is_loopback() {
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        let active = self.active_connections.load(Ordering::Relaxed);
        let accepts = self.accepts.load(Ordering::Relaxed);
        let requests = self.requests.load(Ordering::Relaxed);
        let body = format!(
            "Active connections: {active} \nserver accepts handled requests\n {accepts} {accepts} {requests} \nReading: 0 Writing: {active} Waiting: 0 \n"
        );
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            body,
        )
            .into_response()
    }
}

/// nginx's page for a person's browser when no App answered (`@oneuptime_unavailable_page`):
/// it says so, and tries again by itself every 10 seconds.
const UNAVAILABLE_PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="color-scheme" content="light dark"><meta http-equiv="refresh" content="10"><title>OneUptime is temporarily unavailable</title></head><body style="margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;font-family:system-ui,-apple-system,sans-serif"><p style="margin:0 16px;font-size:15px;text-align:center">OneUptime is temporarily unavailable. This page tries again by itself every 10 seconds.</p></body></html>"#;

/// nginx's answer to every other caller (`@oneuptime_unavailable_json`).
const UNAVAILABLE_JSON: &str =
    r#"{"error":"OneUptime is temporarily unavailable. Try again in a few seconds."}"#;

/// Builds the unavailable answer nginx gives for its own `502` / `503` / `504`
/// (`error_page 502 503 504 $oneuptime_unavailable_answer`), keeping `status`:
/// - `Accept` containing `text/html` (in any case) -> its page, `text/html; charset=utf-8`,
/// - otherwise its JSON, `application/json`.
///
/// Both set `Retry-After: 10` and `Cache-Control: no-cache, no-store, must-revalidate`. nginx
/// sends nothing else there: any other `status` answers `503`.
pub fn upstream_unavailable_response(status: StatusCode, accept_header: Option<&str>) -> Response {
    let code = match status {
        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT => {
            status
        }
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    let wants_html = accept_header.is_some_and(|a| a.to_ascii_lowercase().contains("text/html"));

    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store, must-revalidate"),
    );

    if wants_html {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        (code, headers, UNAVAILABLE_PAGE).into_response()
    } else {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        (code, headers, UNAVAILABLE_JSON).into_response()
    }
}

// ============================================================================
// Status-Page Micro-Cache (256 MiB, 5m idle, Auth bypass, NO stale-while-updating)
// ============================================================================

/// Cache lookup status reported in `X-Cache-Status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheStatus {
    /// Served fresh from cache.
    Hit,
    /// Fetched from upstream and inserted (or not cacheable).
    Miss,
    /// Bypassed (e.g. `Authorization` header present or non-cacheable method/path).
    Bypass,
    /// Served stale after upstream error/timeout/5xx.
    Stale,
    /// Expired entry re-fetched cleanly from upstream.
    Expired,
}

impl CacheStatus {
    /// Header string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "HIT",
            Self::Miss => "MISS",
            Self::Bypass => "BYPASS",
            Self::Stale => "STALE",
            Self::Expired => "EXPIRED",
        }
    }
}

/// Cached upstream response payload.
#[derive(Debug, Clone)]
pub struct CachedUpstreamResponse {
    /// HTTP status code.
    pub status: StatusCode,
    /// Response headers (excluding per-request `X-Request-Id`).
    pub headers: HeaderMap,
    /// Response body bytes.
    pub body: Bytes,
    /// Freshness deadline computed strictly from upstream `Cache-Control`.
    pub fresh_until: Instant,
}

/// Cache key `(scheme, host, request_uri)` for `StatusPageMicroCache`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MicroCacheKey {
    /// Listener scheme (`http` / `https`).
    pub scheme: String,
    /// Normalized host header.
    pub host: String,
    /// Full request URI including query string.
    pub request_uri: String,
}

/// Returns `true` if `method` and `path` are eligible for the status-page micro-cache.
pub fn is_status_page_micro_cache_eligible(method: &Method, path: &str) -> bool {
    if *method != Method::GET && *method != Method::HEAD {
        return false;
    }
    let Some(rest) = path.strip_prefix("/status-page-api/") else {
        return false;
    };
    const SEGMENTS: &[&str] = &[
        "overview/",
        "summary/",
        "master-page/",
        "seo/",
        "badge/",
        "incidents/",
        "episodes/",
        "announcements/",
        "scheduled-maintenance-events/",
    ];
    SEGMENTS.iter().any(|&seg| rest.starts_with(seg))
}

/// Parses upstream `Cache-Control` for micro-cache freshness TTL.
/// Returns `None` if header is missing, has `no-store` / `private` / `no-cache`,
/// or does not explicitly specify a positive `s-maxage` or `max-age`.
/// NEVER invents a default TTL!
pub fn parse_upstream_cache_ttl(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get(header::CACHE_CONTROL)?.to_str().ok()?;
    let mut s_maxage: Option<u64> = None;
    let mut max_age: Option<u64> = None;

    for directive in raw.split(',').map(str::trim) {
        let lower = directive.to_ascii_lowercase();
        if lower == "no-store" || lower == "private" || lower == "no-cache" {
            return None;
        }
        if let Some(val) = lower.strip_prefix("s-maxage=") {
            s_maxage = val.trim_matches('"').parse::<u64>().ok();
        } else if let Some(val) = lower.strip_prefix("max-age=") {
            max_age = val.trim_matches('"').parse::<u64>().ok();
        }
    }
    let secs = s_maxage.or(max_age)?;
    if secs == 0 {
        None
    } else {
        Some(Duration::from_secs(secs))
    }
}

/// Status-page micro-cache enforcing:
/// - `256 MiB` weighted `moka` cache with `5m` idle expiry,
/// - `Authorization` bypass (never serves or stores authenticated responses),
/// - Honors upstream `Cache-Control` ONLY,
/// - Serves stale ONLY on upstream error/timeout/500/502/503/504 — NEVER while updating,
/// - Rewrites `X-Request-Id` to the current request's ID and emits `X-Cache-Status`.
pub struct StatusPageMicroCache {
    cache: FutureCache<MicroCacheKey, CachedUpstreamResponse>,
    max_bytes: u64,
    inflight_locks: Mutex<HashMap<MicroCacheKey, Arc<AsyncMutex<()>>>>,
}

impl fmt::Debug for StatusPageMicroCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageMicroCache")
            .field("entry_count", &self.cache.entry_count())
            .finish()
    }
}

impl Default for StatusPageMicroCache {
    fn default() -> Self {
        Self::new(
            STATUS_PAGE_MICRO_CACHE_MAX_BYTES,
            STATUS_PAGE_MICRO_CACHE_IDLE,
        )
    }
}

impl StatusPageMicroCache {
    /// Creates a new status-page micro-cache with custom byte budget and idle TTL.
    pub fn new(max_bytes: u64, idle_ttl: Duration) -> Self {
        let cache = FutureCache::builder()
            .max_capacity(max_bytes)
            .weigher(|_k: &MicroCacheKey, v: &CachedUpstreamResponse| -> u32 {
                u32::try_from(v.body.len().saturating_add(256)).unwrap_or(u32::MAX)
            })
            .time_to_idle(idle_ttl)
            .eviction_listener(|_k, _v, cause| {
                record_moka_eviction(CacheTier::MemoryLru, cause);
            })
            .build();
        Self {
            cache,
            max_bytes,
            inflight_locks: Mutex::new(HashMap::new()),
        }
    }

    fn lock_for(&self, key: &MicroCacheKey) -> Arc<AsyncMutex<()>> {
        let mut guard = self.inflight_locks.lock();
        Arc::clone(
            guard
                .entry(key.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    /// Executes a cache-aware upstream fetch.
    /// `fetch` returns `Ok((status, headers, body))`, or `Err(reason)` when the App could not be
    /// reached: a kept copy is served then, or nginx's `502` where there is none.
    pub async fn get_or_fetch<F, Fut>(
        &self,
        key: MicroCacheKey,
        has_authorization: bool,
        request_id: &str,
        now: Instant,
        fetch: F,
    ) -> Response
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = UpstreamFetchResult>,
    {
        // Generic only in `fetch`: the cache itself is `look_up` and `keep`, one copy for all.
        let pending = match self.look_up(&key, has_authorization, request_id, now).await {
            MicroCacheLookup::Kept(response) => return response,
            MicroCacheLookup::Fetch(pending) => pending,
        };
        let answer = fetch().await;
        self.keep(key, pending, answer, request_id, now).await
    }

    /// Answers from the cache where it can; otherwise says what the App is to be asked with.
    async fn look_up(
        &self,
        key: &MicroCacheKey,
        has_authorization: bool,
        request_id: &str,
        now: Instant,
    ) -> MicroCacheLookup {
        if has_authorization {
            return MicroCacheLookup::Fetch(PendingFetch {
                bypass: true,
                existing: None,
                _refreshing: None,
            });
        }

        // Fast path: fresh hit
        if let Some(entry) = self.cache.get(key).await {
            if now < entry.fresh_until {
                count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Hit, 1);
                return MicroCacheLookup::Kept(build_cached_response(
                    entry.status,
                    entry.headers,
                    entry.body,
                    request_id,
                    CacheStatus::Hit,
                ));
            }
        }

        // Serialize per-key refreshes so we NEVER serve stale while updating!
        let refreshing = self.lock_for(key).lock_owned().await;

        // Re-check after acquiring lock: an earlier refresh may now be fresh.
        let existing = self.cache.get(key).await;
        if let Some(ref entry) = existing {
            if now < entry.fresh_until {
                count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Hit, 1);
                return MicroCacheLookup::Kept(build_cached_response(
                    entry.status,
                    entry.headers.clone(),
                    entry.body.clone(),
                    request_id,
                    CacheStatus::Hit,
                ));
            }
        }

        count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Miss, 1);
        MicroCacheLookup::Fetch(PendingFetch {
            bypass: false,
            existing,
            _refreshing: Some(refreshing),
        })
    }

    /// Answers with what the App said - or, where it failed, a kept copy - and keeps what may be
    /// kept.
    async fn keep(
        &self,
        key: MicroCacheKey,
        pending: PendingFetch,
        answer: UpstreamFetchResult,
        request_id: &str,
        now: Instant,
    ) -> Response {
        let PendingFetch {
            bypass,
            existing,
            _refreshing,
        } = pending;
        match (answer, existing) {
            (Ok((status, headers, body)), _) if bypass => {
                build_cached_response(status, headers, body, request_id, CacheStatus::Bypass)
            }
            (answer, Some(stale)) if app_failed(&answer) => build_cached_response(
                stale.status,
                stale.headers,
                stale.body,
                request_id,
                CacheStatus::Stale,
            ),
            // Nothing kept to serve: the 502 nginx answers when it cannot reach the App.
            (Err(_), _) => upstream_unavailable_response(StatusCode::BAD_GATEWAY, None),
            (Ok((status, headers, body)), existing) => {
                let cache_status = if existing.is_some() {
                    CacheStatus::Expired
                } else {
                    CacheStatus::Miss
                };
                if status.is_success() {
                    if let Some(ttl) = parse_upstream_cache_ttl(&headers) {
                        let stored = CachedUpstreamResponse {
                            status,
                            headers: headers.clone(),
                            body: body.clone(),
                            fresh_until: now + ttl,
                        };
                        let weight = u32::try_from(stored.body.len().saturating_add(256))
                            .unwrap_or(u32::MAX);
                        if u64::from(weight) > self.max_bytes {
                            count_cache_eviction(
                                CacheTier::MemoryLru,
                                EvictionReason::Oversized,
                                1,
                            );
                        } else {
                            self.cache.insert(key, stored).await;
                        }
                    } else if existing.is_some() {
                        // Upstream stopped permitting caching (e.g. page turned private -> no-store):
                        // evict any previously cached public copy immediately!
                        self.cache.invalidate(&key).await;
                    }
                }
                build_cached_response(status, headers, body, request_id, cache_status)
            }
        }
    }
}

/// What the App answered a micro-cached request: `Ok((status, headers, body))`, or `Err(reason)`
/// when it could not be reached or did not answer in time.
pub type UpstreamFetchResult = Result<(StatusCode, HeaderMap, Bytes), String>;

/// Where a request stands once the micro-cache has been read.
enum MicroCacheLookup {
    /// Answered from the cache.
    Kept(Response),
    /// The App is to be asked.
    Fetch(PendingFetch),
}

/// A request the App is asked, and what the cache holds for it meanwhile.
struct PendingFetch {
    /// It carries `Authorization`: never answered from the cache, nor kept in it.
    bypass: bool,
    /// The copy kept for it, now expired: served stale if the App fails.
    existing: Option<CachedUpstreamResponse>,
    /// Its key's refresh lock, held until the App's answer is kept.
    _refreshing: Option<tokio::sync::OwnedMutexGuard<()>>,
}

/// Whether the App failed as `proxy_cache_use_stale error timeout http_500 http_502 http_503
/// http_504` names failures: it could not be reached, or answered one of those four. Any other
/// answer - a 501 - is passed on.
fn app_failed(answer: &UpstreamFetchResult) -> bool {
    answer.as_ref().map_or(true, |(status, _, _)| {
        matches!(status.as_u16(), 500 | 502 | 503 | 504)
    })
}

fn build_cached_response(
    status: StatusCode,
    mut headers: HeaderMap,
    body: Bytes,
    request_id: &str,
    cache_status: CacheStatus,
) -> Response {
    // `proxy_hide_header X-Request-Id`: the App's never reaches the caller; the request's own
    // does, where it can be a header (#12828).
    headers.remove(&HEADER_X_REQUEST_ID);
    headers.extend(
        HeaderValue::from_str(request_id)
            .ok()
            .map(|id| (HEADER_X_REQUEST_ID.clone(), id)),
    );
    headers.insert(
        HEADER_X_CACHE_STATUS.clone(),
        HeaderValue::from_static(cache_status.as_str()),
    );
    (status, headers, body).into_response()
}

// ============================================================================
// Immutable Hashed Static Asset Cache (512 MiB, 7d, 2xx-only immutable headers)
// ============================================================================

/// Returns the static asset cache key if `path` matches one of the 3 immutable hashed patterns:
/// 1. `^/(accounts|admin|dashboard|public-dashboard|status-page)/dist/.+-[A-Z0-9]{8,}\.(js|css|png|jpe?g|gif|svg|woff2?|eot|ttf|otf)$`
///    (and `/dist/...` on custom domains)
/// 2. `^/(accounts|admin|dashboard|public-dashboard|status-page)/assets/(js/tailwind-[0-9.]+\.js|fonts/.+\.woff2)$`
///    (and `/assets/...` on custom domains)
/// 3. `^/oneuptime-assets/fonts/(?:inter/inter-[a-z-]+|vazirmatn/vazirmatn-arabic)\.[0-9a-f]{10}\.woff2$` (keyed by URI alone across all hosts)
pub fn static_asset_cache_key(host: &str, path: &str) -> Option<String> {
    if is_vendored_font_path(path) {
        return Some(path.to_string());
    }
    if is_immutable_dist_chunk(path) || is_immutable_app_asset(path) {
        return Some(format!("{}:{path}", normalize_hostname(host)));
    }
    None
}

fn strip_spa_prefix(path: &str) -> Option<&str> {
    for prefix in [
        "/accounts/",
        "/admin/",
        "/dashboard/",
        "/public-dashboard/",
        "/status-page/",
    ] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

fn is_immutable_dist_chunk(path: &str) -> bool {
    let dist_rest = if let Some(rest) = strip_spa_prefix(path) {
        rest.strip_prefix("dist/")
    } else {
        path.strip_prefix("/dist/")
    };
    let Some(file_part) = dist_rest else {
        return false;
    };
    let Some((stem, ext)) = file_part.rsplit_once('.') else {
        return false;
    };
    const EXTS: &[&str] = &[
        "js", "css", "png", "jpg", "jpeg", "gif", "svg", "woff", "woff2", "eot", "ttf", "otf",
    ];
    if !EXTS.contains(&ext) {
        return false;
    }
    let Some((prefix, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    !prefix.is_empty()
        && hash.len() >= 8
        && hash
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn is_immutable_app_asset(path: &str) -> bool {
    let asset_rest = if let Some(rest) = strip_spa_prefix(path) {
        rest.strip_prefix("assets/")
    } else {
        path.strip_prefix("/assets/")
    };
    let Some(asset_rest) = asset_rest else {
        return false;
    };
    if let Some(tw) = asset_rest.strip_prefix("js/tailwind-") {
        if let Some(ver) = tw.strip_suffix(".js") {
            return !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        }
    }
    if let Some(font) = asset_rest.strip_prefix("fonts/") {
        return font.ends_with(".woff2") && font.len() > ".woff2".len();
    }
    false
}

fn is_vendored_font_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/oneuptime-assets/fonts/") else {
        return false;
    };
    let Some(without_ext) = rest.strip_suffix(".woff2") else {
        return false;
    };
    let Some((name, hash)) = without_ext.rsplit_once('.') else {
        return false;
    };
    if hash.len() != 10
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    if let Some(variant) = name.strip_prefix("inter/inter-") {
        !variant.is_empty() && variant.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    } else {
        name == "vazirmatn/vazirmatn-arabic"
    }
}

/// Applies immutable 1-year `Cache-Control` and security headers to 2xx static asset responses ONLY.
pub fn apply_static_asset_headers(
    status: StatusCode,
    headers: &mut HeaderMap,
    is_primary_host: bool,
) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if is_primary_host {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            HeaderName::from_static("x-xss-protection"),
            HeaderValue::from_static("1; mode=block"),
        );
    }
    if status.is_success() {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
}

/// Cached immutable static asset entry.
#[derive(Debug, Clone)]
pub struct CachedStaticAsset {
    /// Content-Type header value.
    pub content_type: String,
    /// Optional `Content-Encoding` (`br` / `gzip`).
    pub content_encoding: Option<String>,
    /// Asset payload bytes.
    pub body: Bytes,
}

/// 512 MiB / 7d in-memory cache for immutable hashed static assets.
pub struct StaticAssetCache {
    cache: FutureCache<String, CachedStaticAsset>,
    max_bytes: u64,
}

impl fmt::Debug for StaticAssetCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticAssetCache")
            .field("entry_count", &self.cache.entry_count())
            .finish()
    }
}

impl Default for StaticAssetCache {
    fn default() -> Self {
        Self::new(STATIC_ASSET_CACHE_MAX_BYTES, STATIC_ASSET_CACHE_TTL)
    }
}

impl StaticAssetCache {
    /// Creates a new `StaticAssetCache` with custom byte capacity and TTL.
    pub fn new(max_bytes: u64, ttl: Duration) -> Self {
        let cache = FutureCache::builder()
            .max_capacity(max_bytes)
            .weigher(|_k: &String, v: &CachedStaticAsset| -> u32 {
                u32::try_from(v.body.len().saturating_add(128)).unwrap_or(u32::MAX)
            })
            .time_to_live(ttl)
            .eviction_listener(|_k, _v, cause| {
                record_moka_eviction(CacheTier::MemoryTtl, cause);
            })
            .build();
        Self { cache, max_bytes }
    }

    /// Retrieves a cached asset by key.
    pub async fn get(&self, key: &str) -> Option<CachedStaticAsset> {
        let hit = self.cache.get(key).await;
        count_cache_lookups(
            CacheTier::MemoryTtl,
            if hit.is_some() {
                CacheOutcome::Hit
            } else {
                CacheOutcome::Miss
            },
            1,
        );
        hit
    }

    /// Stores a 2xx static asset in the cache.
    pub async fn insert(&self, key: String, asset: CachedStaticAsset) {
        let weight = u32::try_from(asset.body.len().saturating_add(128)).unwrap_or(u32::MAX);
        if u64::from(weight) > self.max_bytes {
            count_cache_eviction(CacheTier::MemoryTtl, EvictionReason::Oversized, 1);
            return;
        }
        self.cache.insert(key, asset).await;
    }
}

// ============================================================================
// Per-IP Edge Rate Limiter (60 r/s, burst 120, HTTP 429)
// ============================================================================

#[derive(Debug, Clone)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

/// Per-IP token-bucket edge rate limiter protecting `/status-page-api/` and `/public-dashboard-api/`.
#[derive(Debug)]
pub struct EdgeRateLimiter {
    rps: f64,
    burst: f64,
    buckets: Mutex<HashMap<IpAddr, TokenBucket>>,
}

impl Default for EdgeRateLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_EDGE_RATE_LIMIT_RPS, DEFAULT_EDGE_RATE_LIMIT_BURST)
    }
}

impl EdgeRateLimiter {
    /// Creates a rate limiter allowing `rps` sustained requests per second with `burst` capacity.
    pub fn new(rps: f64, burst: f64) -> Self {
        Self {
            rps: rps.max(0.1),
            burst: burst.max(1.0),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` if `path` is subject to edge rate limiting.
    pub fn applies_to_path(path: &str) -> bool {
        path.starts_with("/status-page-api/") || path.starts_with("/public-dashboard-api/")
    }

    /// Attempts to consume 1 token for `client_ip` at instant `now`. Returns `false` if rate-limited (`429`).
    pub fn check(&self, client_ip: IpAddr, now: Instant) -> bool {
        let mut guard = self.buckets.lock();
        if guard.len() > 100_000 {
            guard.retain(|_, b| {
                now.saturating_duration_since(b.last_refill) < Duration::from_secs(60)
            });
        }
        let bucket = guard.entry(client_ip).or_insert(TokenBucket {
            tokens: self.burst,
            last_refill: now,
        });
        let elapsed = now
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.rps).min(self.burst);
        bucket.last_refill = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Standard HTTP `429 Too Many Requests` response.
    pub fn too_many_requests_response() -> Response {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [
                (header::RETRY_AFTER, "1"),
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            ],
            r#"{"error":"Too many requests. Please slow down and try again."}"#,
        )
            .into_response()
    }
}

// ============================================================================
// Precompressed Asset Serving (`.br` / `.gz`) & On-The-Fly Gzip Fallback
// ============================================================================

/// Supported precompressed sibling encodings in preference order (`br` > `gzip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrecompressedEncoding {
    /// Brotli (`.br`).
    Brotli,
    /// Gzip (`.gz`).
    Gzip,
}

impl PrecompressedEncoding {
    /// HTTP `Content-Encoding` header value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Gzip => "gzip",
        }
    }

    /// File suffix written beside the asset on disk.
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Brotli => ".br",
            Self::Gzip => ".gz",
        }
    }
}

/// Extensions eligible for sibling `.br`/`.gz` precompressed serving (parity with `PrecompressedFiles.ts`).
pub const COMPRESSIBLE_EXTENSIONS: &[&str] = &[
    ".js",
    ".mjs",
    ".css",
    ".json",
    ".map",
    ".svg",
    ".wasm",
    ".html",
    ".txt",
    ".xml",
    ".webmanifest",
];

/// Parses an `Accept-Encoding` header according to RFC 9110 q-weights:
/// - `br` beats `gzip` on equal weights,
/// - `x-gzip` maps to `gzip`,
/// - honors `*` wildcard, `identity`, and `q=0` refusals.
pub fn accepted_encodings(accept_encoding: Option<&str>) -> Vec<PrecompressedEncoding> {
    let header_val = accept_encoding.unwrap_or("");
    let mut weights: HashMap<String, f64> = HashMap::new();

    for part in header_val.split(',') {
        let mut pieces = part.split(';');
        let name = pieces.next().unwrap_or("").trim().to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let mut weight = 1.0_f64;
        for param in pieces {
            // `parameter.split("=")`: its first part the key, its second the value, none
            // read as "" - a bare `q` weighs 0, and `q=0.5=1` weighs 0.5. A weight in hex,
            // octal or binary (`q=0x1`), which JavaScript's Number reads, is a refusal here:
            // no client writes one.
            let mut key_value = param.split('=');
            if !key_value
                .next()
                .is_some_and(|key| key.trim().eq_ignore_ascii_case("q"))
            {
                continue;
            }
            let parsed = key_value
                .next()
                .unwrap_or("")
                .trim()
                .parse::<f64>()
                .unwrap_or(0.0);
            weight = if parsed.is_finite() {
                parsed.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        let canonical = if name == "x-gzip" {
            "gzip".to_string()
        } else {
            name
        };
        let entry = weights.entry(canonical).or_insert(0.0);
        if weight > *entry {
            *entry = weight;
        }
    }

    let wildcard = weights.get("*").copied().unwrap_or(0.0);
    let identity = weights.get("identity").copied();
    let weight_of = |enc: &str| -> f64 { weights.get(enc).copied().unwrap_or(wildcard) };

    let mut candidates = [
        (PrecompressedEncoding::Brotli, weight_of("br"), 0usize),
        (PrecompressedEncoding::Gzip, weight_of("gzip"), 1usize),
    ]
    .into_iter()
    .filter(|&(_, q, _)| q > 0.0 && identity.is_none_or(|id_q| q >= id_q))
    .collect::<Vec<_>>();

    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    candidates.into_iter().map(|(enc, _, _)| enc).collect()
}

/// `path` decoded as JavaScript's `decodeURIComponent` decodes it: `None` where that throws - a
/// `%` without two hex digits after it, or bytes that are no UTF-8.
pub(crate) fn decode_uri_component(path: &str) -> Option<std::borrow::Cow<'_, str>> {
    let bytes = path.as_bytes();
    let well_formed = bytes
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b == b'%')
        .all(|(at, _)| {
            bytes
                .get(at + 1..at + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        });
    well_formed
        .then(|| {
            percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()
        })
        .flatten()
}

/// Validates and resolves `request_path` under `root` for precompressed asset serving, as
/// PrecompressedFiles.getRequestedFile does: rejects an address `decodeURIComponent` cannot
/// decode, NUL bytes, trailing slashes, dotfiles, path traversal, and non-compressible extensions.
pub fn resolve_compressible_file(root: &Path, request_path: &str) -> Option<PathBuf> {
    let decoded = decode_uri_component(request_path)?;
    if decoded.contains('\0') || decoded.ends_with('/') || decoded.ends_with('\\') {
        return None;
    }
    let ext = Path::new(decoded.as_ref())
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))?;
    if !COMPRESSIBLE_EXTENSIONS.iter().any(|&c| c == ext) {
        return None;
    }
    let segments: Vec<&str> = decoded
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() || segments.iter().any(|s| s.starts_with('.')) {
        return None;
    }
    let mut joined = root.to_path_buf();
    for seg in segments {
        joined.push(seg);
    }
    joined.starts_with(root).then_some(joined)
}

/// Infers MIME `Content-Type` from a file extension, as Express gives a file one (`res.type` and
/// `send`, with mime@1): a charset only for text/*, application/javascript and application/json.
pub fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("wasm") => "application/wasm",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        Some("webmanifest") => "application/manifest+json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        _ => "application/octet-stream",
    }
}

/// Resolved precompressed (or uncompressed) file ready to stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecompressedAsset {
    /// Bytes to send in the HTTP body.
    pub body: Bytes,
    /// Original file's `Content-Type`.
    pub content_type: &'static str,
    /// Chosen `Content-Encoding` (`Some("br")`, `Some("gzip")`, or `None`).
    pub content_encoding: Option<&'static str>,
    /// Whether `Vary: Accept-Encoding` MUST be emitted: whenever `.br`/`.gz` siblings exist, or the
    /// body is one nginx's gzip would compress for a browser that takes gzip.
    pub vary_accept_encoding: bool,
}

/// Serves a file from `root` with sibling `.br` / `.gz` negotiation (`compressed_mtime >= orig_mtime`),
/// falling back to on-the-fly level-5 gzip for compressible bodies `>= 1000` bytes, as nginx's
/// gzip compressed a file the App sent as it is.
pub fn serve_precompressed_file(
    root: &Path,
    request_path: &str,
    accept_encoding: Option<&str>,
    cache_control: &str,
) -> Option<Response> {
    let orig_path = resolve_compressible_file(root, request_path)?;
    let orig_meta = std::fs::metadata(&orig_path).ok()?;
    if !orig_meta.is_file() {
        return None;
    }
    let orig_mtime = orig_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let content_type = content_type_for_path(&orig_path);

    // Check which precompressed siblings exist and are fresh (mtime >= original)
    let mut available = Vec::new();
    for enc in [PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip] {
        let mut sibling = orig_path.as_os_str().to_os_string();
        sibling.push(enc.suffix());
        let sibling_path = PathBuf::from(sibling);
        if let Ok(meta) = std::fs::metadata(&sibling_path) {
            if meta.is_file() {
                let enc_mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                if enc_mtime >= orig_mtime {
                    available.push((enc, sibling_path));
                }
            }
        }
    }

    let accepted = accepted_encodings(accept_encoding);
    let chosen = accepted
        .iter()
        .find_map(|wanted| available.iter().find(|(encoding, _)| encoding == wanted));
    let asset = match chosen {
        Some((encoding, sibling)) => PrecompressedAsset {
            body: Bytes::from(std::fs::read(sibling).ok()?),
            content_type,
            content_encoding: Some(encoding.as_str()),
            vary_accept_encoding: true,
        },
        // Sent as it is, as the App sent it through nginx's gzip: compressed when it is at
        // least gzip_min_length and the browser takes gzip (every compressible extension's type
        // is in gzip_types), and said to vary by Accept-Encoding whether or not (gzip_vary) -
        // as it is anyway where it has encodings beside it.
        None => {
            let raw = std::fs::read(&orig_path).ok()?;
            let gzip_eligible = raw.len() >= GZIP_MIN_LENGTH_BYTES;
            let gzipped = (gzip_eligible && accepted.contains(&PrecompressedEncoding::Gzip))
                .then(|| gzip_bytes_level5(&raw))
                .flatten();
            let vary_accept_encoding = gzip_eligible || !available.is_empty();
            match gzipped {
                Some(gzipped) => PrecompressedAsset {
                    body: Bytes::from(gzipped),
                    content_type,
                    content_encoding: Some("gzip"),
                    vary_accept_encoding: true,
                },
                None => PrecompressedAsset {
                    body: Bytes::from(raw),
                    content_type,
                    content_encoding: None,
                    vary_accept_encoding,
                },
            }
        }
    };

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    if let Ok(cc) = HeaderValue::from_str(cache_control) {
        headers.insert(header::CACHE_CONTROL, cc);
    }
    if asset.vary_accept_encoding {
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if let Some(enc) = asset.content_encoding {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }

    Some((StatusCode::OK, headers, Body::from(asset.body)).into_response())
}

/// On-the-fly gzip compression fallback (level 5) for bodies `>= 1000` bytes
/// when the response has no `Content-Encoding` header yet and the client accepts `gzip`.
pub fn maybe_gzip_response_body(
    headers: &mut HeaderMap,
    body: Bytes,
    accept_encoding: Option<&str>,
) -> Bytes {
    if headers.contains_key(header::CONTENT_ENCODING) || body.len() < GZIP_MIN_LENGTH_BYTES {
        return body;
    }
    if !accepted_encodings(accept_encoding).contains(&PrecompressedEncoding::Gzip) {
        return body;
    }
    gzip_bytes_level5(&body).map_or(body, |compressed| {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        headers.remove(header::CONTENT_LENGTH);
        Bytes::from(compressed)
    })
}

/// Compresses `data` with gzip at compression level 5.
pub fn gzip_bytes_level5(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(5));
    encoder.write_all(data).ok()?;
    encoder.finish().ok()
}

#[cfg(test)]
mod cache_metrics_tests {
    use super::*;
    use ou_runtime::app_metrics::cache::{CACHE_EVICTION_COUNT, CACHE_REQUEST_COUNT};

    #[tokio::test]
    async fn status_page_and_static_asset_caches_record_lookups_and_oversized_evictions() {
        let micro = StatusPageMicroCache::new(512, Duration::from_secs(60));
        let key = MicroCacheKey {
            scheme: "https".to_string(),
            host: "status.example.com".to_string(),
            request_uri: "/status-page-api/overview".to_string(),
        };
        let now = Instant::now();
        let lru_miss_before =
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_lru"), ("outcome", "miss")]);
        let lru_hit_before =
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_lru"), ("outcome", "hit")]);
        let lru_oversized_before =
            CACHE_EVICTION_COUNT.sum_of(&[("cache.tier", "memory_lru"), ("reason", "oversized")]);

        // Small cacheable response: miss, then hit.
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=60"),
        );
        let resp = micro
            .get_or_fetch(key.clone(), false, "req-1", now, || {
                let h = headers.clone();
                async move { Ok((StatusCode::OK, h, Bytes::from_static(b"ok"))) }
            })
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_lru"), ("outcome", "miss")]),
            lru_miss_before + 1.0
        );

        let resp2 = micro
            .get_or_fetch(key, false, "req-2", now, || async {
                Ok((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    HeaderMap::new(),
                    Bytes::new(),
                ))
            })
            .await;
        assert_eq!(resp2.status(), StatusCode::OK);
        assert_eq!(
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_lru"), ("outcome", "hit")]),
            lru_hit_before + 1.0
        );

        // Oversized response (> 512 bytes weight) is counted under reason="oversized".
        let big_key = MicroCacheKey {
            scheme: "https".to_string(),
            host: "status.example.com".to_string(),
            request_uri: "/status-page-api/huge".to_string(),
        };
        let _ = micro
            .get_or_fetch(big_key, false, "req-3", now, || {
                let h = headers.clone();
                async move { Ok((StatusCode::OK, h, Bytes::from(vec![b'x'; 1024]))) }
            })
            .await;
        assert_eq!(
            CACHE_EVICTION_COUNT.sum_of(&[("cache.tier", "memory_lru"), ("reason", "oversized")]),
            lru_oversized_before + 1.0
        );

        // StaticAssetCache records memory_ttl miss, hit, and oversized rejection.
        let assets = StaticAssetCache::new(256, Duration::from_secs(60));
        let ttl_miss_before =
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "miss")]);
        let ttl_hit_before =
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "hit")]);
        let ttl_oversized_before =
            CACHE_EVICTION_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("reason", "oversized")]);

        assert!(assets.get("/a.js").await.is_none());
        assert_eq!(
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "miss")]),
            ttl_miss_before + 1.0
        );
        assets
            .insert(
                "/a.js".to_string(),
                CachedStaticAsset {
                    content_type: "application/javascript".to_string(),
                    content_encoding: None,
                    body: Bytes::from_static(b"1+1"),
                },
            )
            .await;
        assert!(assets.get("/a.js").await.is_some());
        assert_eq!(
            CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "hit")]),
            ttl_hit_before + 1.0
        );
        assets
            .insert(
                "/huge.js".to_string(),
                CachedStaticAsset {
                    content_type: "application/javascript".to_string(),
                    content_encoding: None,
                    body: Bytes::from(vec![b'y'; 512]),
                },
            )
            .await;
        assert_eq!(
            CACHE_EVICTION_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("reason", "oversized")]),
            ttl_oversized_before + 1.0
        );
    }
}
