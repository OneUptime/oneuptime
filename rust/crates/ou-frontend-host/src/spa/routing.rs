//! Exact segment-boundary route reservations, SPA app definitions, and host configuration.

use super::*;
use ou_security::OnCallCalendarFeedRateLimit;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

// ============================================================================
// Exact Segment-Boundary RouteReservations (parity with RouteReservations.ts)
// ============================================================================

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

// ============================================================================
// StatusPage Fallback CSP (parity with StatusPageContentSecurityPolicy.ts)
// ============================================================================

/// Strict fallback Content-Security-Policy applied ONLY to documents served under `/status-page*`
/// (shared origin with the authenticated app). Intentionally omitted on custom-domain `/`.
pub const STATUS_PAGE_FALLBACK_CSP: &str =
    "script-src 'self' 'unsafe-inline' https:; script-src-attr 'none'; object-src 'none'; base-uri 'none'";

/// Returns `true` iff `path` is `/status-page`, `/status-page/`, or `/status-page/*`.
pub fn is_status_page_fallback_document_path(path: &str) -> bool {
    let clean = path.split('?').next().unwrap_or(path);
    clean == "/status-page" || clean == "/status-page/" || clean.starts_with("/status-page/")
}

// ============================================================================
// All 5 SPA Apps & Static Host Router
// ============================================================================

/// Identifier for each of the 5 frontend SPAs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpaApp {
    /// `/accounts` (`primary_host_only = true`, `static_files_on_every_host = true`).
    Accounts,
    /// `/dashboard` (`primary_host_only = true`).
    Dashboard,
    /// `/admin` (`primary_host_only = true`, MasterAdmin gated).
    Admin,
    /// `/status-page` (primary + custom domain).
    StatusPage,
    /// `/public-dashboard` (primary + custom domain).
    PublicDashboard,
}

impl SpaApp {
    /// URL mount prefix for this SPA.
    pub fn route_prefix(self) -> &'static str {
        match self {
            Self::Accounts => "/accounts",
            Self::Dashboard => "/dashboard",
            Self::Admin => "/admin",
            Self::StatusPage => "/status-page",
            Self::PublicDashboard => "/public-dashboard",
        }
    }

    /// Its folder under `packages/App/FeatureSet`, where the image keeps its
    /// `public/` files (`dist/`, `assets/`) as the Node image does.
    pub fn folder(self) -> &'static str {
        match self {
            Self::Accounts => "Accounts",
            Self::Dashboard => "Dashboard",
            Self::Admin => "AdminDashboard",
            Self::StatusPage => "StatusPage",
            Self::PublicDashboard => "PublicDashboard",
        }
    }

    /// Every SPA, in the order Node registers them.
    pub const ALL: [Self; 5] = [
        Self::Accounts,
        Self::Dashboard,
        Self::Admin,
        Self::StatusPage,
        Self::PublicDashboard,
    ];

    /// Whether HTML documents of this SPA are restricted to the primary host.
    pub fn primary_host_only(self) -> bool {
        matches!(self, Self::Accounts | Self::Dashboard | Self::Admin)
    }

    /// Whether built static files (`dist/`, `assets/`, `env.js`) stay accessible on every host
    /// even when `primary_host_only` is true (required for `FormDomainPage`).
    pub fn static_files_on_every_host(self) -> bool {
        matches!(
            self,
            Self::Accounts | Self::StatusPage | Self::PublicDashboard
        )
    }
}

/// Configuration for the static SPA host.
#[derive(Debug, Clone)]
pub struct SpaHostConfig {
    /// Normalized primary `HOST` (e.g. `"oneuptime.com"` or `"localhost"`).
    pub primary_host: String,
    /// Public HTTP scheme (`"http"` or `"https"`).
    pub http_protocol: String,
    /// Whether SaaS billing mode is active (`BILLING_ENABLED`).
    pub billing_enabled: bool,
    /// Public environment variables serialized into `env.js` and inlined into SPA HTML
    /// ([`frontend_environment`]; by default, this process's).
    pub public_env: BTreeMap<String, String>,
    /// Root directories containing built `dist/` and `assets/` per SPA (by default, where the
    /// image keeps them: [`image_app_public_dirs`]).
    pub app_public_dirs: HashMap<SpaApp, PathBuf>,
    /// Base `manifest.json` JSON document.
    pub base_manifest: serde_json::Value,
    /// Service worker script contents served at `/service-worker.js` and `/sw.js`.
    pub service_worker_js: String,
    /// `browserconfig.xml` content served at `/browserconfig.xml`.
    pub browserconfig_xml: String,
}

impl Default for SpaHostConfig {
    fn default() -> Self {
        Self {
            primary_host: "localhost".to_string(),
            http_protocol: "https".to_string(),
            billing_enabled: false,
            public_env: frontend_environment(
                &EnvSource::from_process_env().unwrap_or_default(),
                &process_environment_names(),
            ),
            app_public_dirs: image_app_public_dirs(&image_files_root()),
            base_manifest: serde_json::json!({
                "id": "/dashboard",
                "name": "OneUptime",
                "short_name": "OneUptime",
                "description": "OneUptime - Open-source observability and status page platform.",
                "start_url": "/dashboard",
                "display": "standalone",
                "iarc_rating_id": "oneuptime-rating",
                "scope_extensions": [{"origin": "https://*.oneuptime.com"}],
                "screenshots": [{"src": "/dashboard/assets/img/screenshot.png"}],
                "icons": [{"src": "/dashboard/assets/img/OneUptimePNG/1.png", "sizes": "192x192"}],
                "shortcuts": [
                    {
                        "name": "OneUptime Incidents",
                        "short_name": "Incidents",
                        "description": "Open OneUptime incidents",
                        "url": "/dashboard"
                    }
                ]
            }),
            service_worker_js: "self.addEventListener('fetch', () => {});\n".to_string(),
            browserconfig_xml: r#"<?xml version="1.0" encoding="utf-8"?><browserconfig><msapplication><tile><TileColor>#000000</TileColor></tile></msapplication></browserconfig>"#.to_string(),
        }
    }
}

/// Shared runtime state for the SPA host.
#[derive(Debug, Clone)]
pub struct SpaHostState {
    /// SPA configuration.
    pub config: Arc<SpaHostConfig>,
    /// Neutral branding hook.
    pub branding: Arc<dyn ProductBrandingProvider>,
    /// Custom-domain & public page resolver.
    pub resolver: Arc<dyn FrontendDomainResolver>,
    /// What the requests for a page's RSS feed and for its maintenance calendar are counted by,
    /// each per page and address, with the on-call calendars' limits.
    pub calendar_limits: OnCallCalendarFeedRateLimit,
}

/// The page a feed's request names, as the request is counted: a short hash, so a host name
/// never becomes a raw key. `feed` keeps a page's feeds apart: `s` is its maintenance calendar
/// (`StatusPageMaintenanceCalendarFeed.getRateLimitKey`), `r` its RSS feed (`rssFeedRateLimit`
/// of Node's `Frontend/Index.ts`).
pub(super) fn feed_limit_key(feed: &str, id_or_host: &str) -> String {
    let page = id_or_host.trim().to_lowercase();
    if page.is_empty() {
        return format!("{feed}:none");
    }
    let digest = hex::encode(Sha256::digest(page.as_bytes()));
    format!("{feed}:{}", digest.get(..16).unwrap_or_default())
}
