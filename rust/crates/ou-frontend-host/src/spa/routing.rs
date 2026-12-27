//! Which addresses the pages answer and which they leave to the API, the ingest and the feeds
//! (`RouteReservations.ts`).

/// All ingest route prefixes reserved against SPA HTML fallbacks.
pub const INGEST_ROUTE_PREFIXES_TO_SKIP: &[&str] = &[
    "/telemetry",
    "/otlp",
    "/opentelemetry.proto.collector",
    "/fluentd",
    "/syslog",
    "/session-replay",
    "/source-maps",
    "/dsyms",
    "/vercel",
    "/aws-firehose",
    "/gcp-pubsub",
    "/opamp",
    "/android-agent",
    "/kubernetes-cost",
    "/security-events",
    "/change-events",
    "/openlineage",
    "/dbt",
    "/fivetran",
    "/airbyte",
    "/pyroscope",
    "/prometheus",
    "/loki",
    "/services",
    "/datadog",
    "/sentry",
    "/api/v2/logs",
    "/metrics",
    "/probe-ingest",
    "/ingestor",
    "/probe",
    "/monitor",
    "/server-monitor-ingest",
    "/server-monitor",
    "/incoming-request-ingest",
    "/incoming-request",
    "/heartbeat",
    "/incoming-email",
    "/worker",
    "/runbook",
];

/// Route prefixes that the Dashboard SPA catch-all fallback MUST NOT answer.
pub const DASHBOARD_FALLBACK_EXTRA_PREFIXES: &[&str] = &[
    "/status-page",
    "/status-page-api",
    "/status-page-sso-api",
    "/status-page-oidc-api",
    "/status-page-identity-api",
    "/public-dashboard",
    "/public-dashboard-api",
    "/api",
    "/identity",
    "/notification",
    "/realtime",
    "/workflow",
    "/workers",
    "/mcp",
    "/analytics-api",
    "/file",
    "/docs",
    "/reference",
    "/install",
    "/oneuptime-assets",
    "/.well-known",
    "/l",
    "/manifest.json",
    "/service-worker.js",
    "/sw.js",
    "/browserconfig.xml",
    "/rss",
    "/llms.txt",
    "/maintenance.ics",
];

/// Route prefixes that the StatusPage custom-domain catch-all fallback MUST NOT answer.
pub const STATUS_PAGE_DOMAIN_FALLBACK_EXTRA_PREFIXES: &[&str] = &[
    "/status-page-api",
    "/status-page-sso-api",
    "/status-page-oidc-api",
    "/status-page-identity-api",
    "/public-dashboard-api",
    "/install",
    "/oneuptime-assets",
    "/.well-known",
    "/rss",
    "/llms.txt",
    "/maintenance.ics",
];

/// Static built folders under every SPA prefix where missing files MUST return `404 no-store`.
pub const FRONTEND_STATIC_FOLDERS: &[&str] = &["dist", "assets"];

/// Prefix match on exact path segment boundaries: `path == prefix || path.starts_with("{prefix}/")`.
/// Ensures e.g. `/server-monitor` does NOT reserve `/server-monitor-ingest/...` and
/// `/runbook` does NOT reserve `/runbooks`.
pub fn is_route_reserved_against_spa_fallback(prefixes: &[&str], path: &str) -> bool {
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    prefixes.iter().any(|&prefix| {
        clean == prefix
            || (clean.starts_with(prefix) && clean.as_bytes().get(prefix.len()) == Some(&b'/'))
    })
}

/// Returns `true` if `path` must NOT be answered by the Dashboard SPA fallback.
pub fn should_skip_dashboard_fallback_route(path: &str) -> bool {
    is_route_reserved_against_spa_fallback(DASHBOARD_FALLBACK_EXTRA_PREFIXES, path)
        || is_route_reserved_against_spa_fallback(INGEST_ROUTE_PREFIXES_TO_SKIP, path)
}

/// Returns `true` if `path` must NOT be answered by the custom-domain StatusPage fallback.
pub fn should_skip_status_page_domain_fallback_route(path: &str) -> bool {
    is_route_reserved_against_spa_fallback(STATUS_PAGE_DOMAIN_FALLBACK_EXTRA_PREFIXES, path)
        || is_route_reserved_against_spa_fallback(INGEST_ROUTE_PREFIXES_TO_SKIP, path)
}

/// Returns `true` if `path` points to a built static file (`/<app>/dist/*` or `/<app>/assets/*`).
pub fn is_frontend_static_file_path(route_prefix: &str, path: &str) -> bool {
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    FRONTEND_STATIC_FOLDERS
        .iter()
        .any(|folder| clean.starts_with(&format!("{route_prefix}/{folder}/")))
}
