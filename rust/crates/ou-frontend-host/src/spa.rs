//! Static frontend SPA host for all 5 OneUptime SPAs (`/accounts`, `/dashboard`,
//! `/admin`, `/status-page`, `/public-dashboard`), exact segment-boundary
//! `RouteReservations`, neutral `ProductBranding` hook for `/manifest.json`,
//! custom-domain fallback dispatch, root feed/discovery endpoints, and static-allowlist
//! `/install/:name[/:file]` script host (`#13756`).

use crate::feeds::{
    calendar_etag, format_rfc2822_utc, if_none_match_matches, render_public_dashboard_llms_txt,
    render_status_page_llms_txt, render_status_page_maintenance_ics, render_status_page_rss_xml,
    rss_etag, StatusPageMaintenanceFeedData, StatusPageRssFeedData, LLMS_TXT_CACHE_CONTROL,
    MAINTENANCE_CALENDAR_CACHE_CONTROL, MAINTENANCE_CALENDAR_FILE_NAME,
    MAINTENANCE_CALENDAR_RESPONSE_MAX_AGE_SECONDS, PRIVATE_FEED_CACHE_CONTROL,
    PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL, STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
    STATUS_PAGE_CALENDAR_NOT_FOUND_MESSAGE, STATUS_PAGE_CALENDAR_SIGN_IN_MESSAGE,
};
use crate::ingress::{
    apply_static_asset_headers, content_type_for_path, is_primary_host, serve_precompressed_file,
    static_asset_cache_key, EdgeRateLimiter,
};
use crate::public_pages::{
    is_uuid, read_frontend_tailwind_classes, status_page_loads_tailwind_runtime,
    StatusPageBootstrap,
};
use crate::tls::normalize_hostname;
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use chrono::{Duration, Utc};
use ou_config::EnvSource;
use ou_security::OnCallCalendarFeedRateLimit;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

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
// Neutral ProductBranding Hook & Branded Manifest (parity with BrandedManifest.ts)
// ============================================================================

/// Default upstream product name.
pub const DEFAULT_PRODUCT_NAME: &str = "OneUptime";

/// Neutral product branding metadata supplied by an enterprise or installation hook.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductBranding {
    /// Custom installation product name (`"OneUptime"` when unrenamed).
    pub product_name: Option<String>,
    /// Optional custom browser favicon URL.
    pub favicon_url: Option<String>,
    /// Optional custom light-theme logo URL.
    pub logo_url: Option<String>,
    /// Optional custom dark-theme logo URL.
    pub dark_logo_url: Option<String>,
}

impl ProductBranding {
    /// Returns the effective product name (defaults to `"OneUptime"`).
    pub fn effective_product_name(&self) -> &str {
        self.product_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_PRODUCT_NAME)
    }

    /// Returns `true` when the installation has customized the product name.
    pub fn is_renamed(&self) -> bool {
        self.effective_product_name() != DEFAULT_PRODUCT_NAME
    }

    /// Returns `true` when either product name or favicon has been customized.
    pub fn is_customized(&self) -> bool {
        self.is_renamed()
            || self
                .favicon_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty())
    }
}

/// Trait hook providing active `ProductBranding` for `/manifest.json` and SPA HTML templates.
#[async_trait]
pub trait ProductBrandingProvider: Send + Sync + fmt::Debug {
    /// Resolves active product branding (`None` means default branding).
    async fn current_branding(&self) -> Option<ProductBranding>;
}

/// Default branding provider returning `None` (default product branding).
#[derive(Debug, Default)]
pub struct DefaultProductBrandingProvider;

#[async_trait]
impl ProductBrandingProvider for DefaultProductBrandingProvider {
    async fn current_branding(&self) -> Option<ProductBranding> {
        None
    }
}

/// Static branding provider useful for configured installations and unit tests.
#[derive(Debug, Clone)]
pub struct StaticProductBrandingProvider(pub Option<ProductBranding>);

#[async_trait]
impl ProductBrandingProvider for StaticProductBrandingProvider {
    async fn current_branding(&self) -> Option<ProductBranding> {
        self.0.clone()
    }
}

/// Replaces `OneUptime` where it is a word of its own with `replacement`, as
/// ProductBrandingUtil.replaceProductName does:
/// `/(^|[^A-Za-z0-9_\-/.@])OneUptime(s?)(?![A-Za-z0-9_/@]|\.[A-Za-z0-9])/g`, its plural or
/// genitive "s" kept. Never inside a domain, an address, a path or a handle; with no
/// `replacement` to put there, `input` stays as it is.
pub fn replace_product_name_words(input: &str, replacement: &str) -> String {
    if replacement.trim().is_empty() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    for (at, _) in input.match_indices(DEFAULT_PRODUCT_NAME) {
        let starts_word = input[..at].chars().next_back().is_none_or(|c| {
            !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | '@'))
        });
        let end = at + DEFAULT_PRODUCT_NAME.len();
        let plural = input[end..].starts_with('s');
        let word_end = end + usize::from(plural);
        if starts_word && !continues_product_name(&input[word_end..]) {
            out.push_str(&input[copied..at]);
            out.push_str(replacement);
            copied = end;
        }
    }
    out.push_str(&input[copied..]);
    out
}

/// `(?![A-Za-z0-9_/@]|\.[A-Za-z0-9])`: what `rest`, after the product name, may not start with.
fn continues_product_name(rest: &str) -> bool {
    let mut chars = rest.chars();
    match chars.next() {
        Some('.') => chars.next().is_some_and(|c| c.is_ascii_alphanumeric()),
        Some(c) => c.is_ascii_alphanumeric() || matches!(c, '_' | '/' | '@'),
        None => false,
    }
}

/// Produces a customized `/manifest.json` matching `BrandedManifest.ts`, or `None` when
/// the installation uses default branding (in which case the static file is served as-is).
pub fn apply_product_branding_to_manifest(
    manifest: &serde_json::Value,
    branding: Option<&ProductBranding>,
) -> Option<serde_json::Value> {
    let branding = branding.filter(|b| b.is_customized())?;
    // The manifest is the build's own object. Node would spread anything else into one; here a
    // manifest that is no object is served as it is.
    let mut obj = manifest.as_object()?.clone();
    let is_renamed = branding.is_renamed();
    let product_name = branding.effective_product_name();

    obj.remove("screenshots");

    if is_renamed {
        obj.insert(
            "name".to_string(),
            serde_json::Value::String(product_name.to_string()),
        );
        obj.insert(
            "short_name".to_string(),
            serde_json::Value::String(product_name.to_string()),
        );
        obj.remove("iarc_rating_id");
        obj.remove("scope_extensions");
        if let Some(desc) = obj.get("description").and_then(|v| v.as_str()) {
            obj.insert(
                "description".to_string(),
                serde_json::Value::String(replace_product_name_words(desc, product_name)),
            );
        }
    }

    let favicon = branding
        .favicon_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(url) = favicon {
        obj.insert(
            "icons".to_string(),
            serde_json::json!([{
                "src": url,
                "sizes": "any",
                "purpose": "any"
            }]),
        );
    }

    if let Some(shortcuts) = obj.get("shortcuts").and_then(|v| v.as_array()).cloned() {
        let updated: Vec<serde_json::Value> = shortcuts
            .into_iter()
            .map(|item| {
                // As with the manifest: a shortcut that is no object stays as it is, where Node
                // would spread it into one.
                let Some(mut sc) = item.as_object().cloned() else {
                    return item;
                };
                if is_renamed {
                    for key in ["name", "short_name", "description"] {
                        if let Some(text) = sc.get(key).and_then(|v| v.as_str()) {
                            sc.insert(
                                key.to_string(),
                                serde_json::Value::String(replace_product_name_words(
                                    text,
                                    product_name,
                                )),
                            );
                        }
                    }
                }
                if let Some(url) = favicon {
                    sc.insert(
                        "icons".to_string(),
                        serde_json::json!([{ "src": url, "sizes": "any" }]),
                    );
                }
                serde_json::Value::Object(sc)
            })
            .collect();
        obj.insert("shortcuts".to_string(), serde_json::Value::Array(updated));
    }

    Some(serde_json::Value::Object(obj))
}

// ============================================================================
// Custom-Domain & Public Page Resolution Traits
// ============================================================================

/// Kind of public page mapped to a custom domain.
/// Precedence order: `DashboardDomain` -> `FormDomain` (raw `Host` only) -> `StatusPage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomDomainKind {
    /// Custom domain mapped to a Public Dashboard.
    DashboardDomain {
        /// Public dashboard identifier.
        dashboard_id: String,
    },
    /// Custom domain of an intake Form (renders Accounts template as `FormDomainPage`). Node's
    /// resolution names no form: the page's title is
    /// [`FrontendDomainResolver::form_name_on_custom_domain`], or the host.
    FormDomain,
    /// Custom domain mapped to a Status Page (default fallback).
    StatusPage {
        /// Status page identifier.
        status_page_id: String,
    },
}

/// Metadata used to render a Status Page HTML document, RSS feed, iCal feed, or `llms.txt`:
/// Node's `StatusPageData` (`getStatusPageData`), with the heads its page is rendered with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageDocumentMeta {
    /// Status page identifier.
    pub id: String,
    /// Page title.
    pub title: String,
    /// Page description.
    pub description: String,
    /// The favicon the page links (`faviconUrl`).
    pub favicon_url: String,
    /// Whether search engines may index the page: where not, it is sent with
    /// `X-Robots-Tag: noindex, nofollow`.
    pub allow_search_engine_indexing: bool,
    /// Theme head setting (`light` | `dark` | `system`: `getStatusPageThemeHead(theme).setting`).
    pub theme: String,
    /// Visual theme head setting (`modern` | `bold` | `minimal` | `compact`).
    pub visual_theme: String,
    /// Language code (e.g. `"en"`, `"fa"`).
    pub lang: String,
    /// Text direction (`"ltr"` | `"rtl"`).
    pub dir: String,
    /// What the page's HTML tells the app of the page at its address
    /// (`statusPageBootstrapJson`): on the page's own domain only.
    pub bootstrap: Option<crate::public_pages::StatusPageBootstrap>,
    /// Whether the page has header or footer HTML, or JavaScript, of its own (`hasCustomCode`).
    pub has_custom_code: bool,
    /// The classes that code writes (`customCodeClasses`): `None` where only Tailwind's
    /// runtime can tell.
    pub custom_code_classes: Option<Vec<String>>,
    /// The name the page was found by, on a domain of its own (`host`); `None` on a preview link.
    pub host: Option<String>,
    /// Whether anyone may read the page (`isOpenToEveryone`).
    pub is_open_to_everyone: bool,
    /// Whether this status page is archived or missing (`404`: Node's `PUBLIC_PAGE_NOT_FOUND`).
    pub is_archived_or_missing: bool,
}

impl StatusPageDocumentMeta {
    /// What a status page's HTML is rendered with when no page answers (Node's defaults):
    /// as Node's `PUBLIC_PAGE_NOT_FOUND`, a 404 kept out of search results.
    pub fn not_found() -> Self {
        Self {
            title: crate::public_pages::DEFAULT_STATUS_PAGE_TITLE.to_string(),
            description: crate::public_pages::DEFAULT_STATUS_PAGE_DESCRIPTION.to_string(),
            favicon_url: crate::public_pages::DEFAULT_STATUS_PAGE_FAVICON_URL.to_string(),
            theme: "light".to_string(),
            visual_theme: "modern".to_string(),
            lang: crate::public_pages::DEFAULT_STATUS_PAGE_LANGUAGE.to_string(),
            dir: "ltr".to_string(),
            is_archived_or_missing: true,
            ..Self::default()
        }
    }
}

/// Metadata used to render a Public Dashboard HTML document or `llms.txt`: Node's
/// `PublicDashboardData` (`getPublicDashboardData`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicDashboardDocumentMeta {
    /// Public dashboard identifier.
    pub id: String,
    /// Dashboard title.
    pub title: String,
    /// Dashboard description.
    pub description: String,
    /// Theme head setting (`light` | `dark` | `system`: `getDashboardThemeHead(theme).setting`).
    pub theme: String,
    /// Whether this dashboard is missing or private (`404`: Node's `PUBLIC_PAGE_NOT_FOUND`).
    pub is_private_or_missing: bool,
}

impl PublicDashboardDocumentMeta {
    /// What a public dashboard's HTML is rendered with when no dashboard answers (Node's
    /// defaults): as Node's `PUBLIC_PAGE_NOT_FOUND`, a 404 kept out of search results.
    pub fn not_found() -> Self {
        Self {
            title: crate::public_pages::DEFAULT_PUBLIC_DASHBOARD_TITLE.to_string(),
            description: crate::public_pages::DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION.to_string(),
            theme: "system".to_string(),
            is_private_or_missing: true,
            ..Self::default()
        }
    }
}

/// What the admin dashboard's page answers someone signed in who is not a
/// master admin (Node's `NOT_A_MASTER_ADMIN_MESSAGE`).
pub const NOT_A_MASTER_ADMIN_MESSAGE: &str =
    "Unauthorized: Only master admins can access the admin dashboard.";

/// A request's session, read the one way every route reads it (Node's
/// `readRequestSession`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestSession {
    /// No access token: no `user-token` cookie, and no bearer token.
    None,
    /// A token that does not verify or has expired, or whose session has
    /// ended.
    Invalid,
    /// A live session (a blocked person's too), and whether its person is a
    /// master admin now - not only when the token was signed.
    Signed {
        /// Whether the session's person is a master admin.
        is_master_admin: bool,
    },
}

/// Why a request's session could not be read. The page is refused with it,
/// never served on the token's word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReadError {
    /// The status the refusal carries.
    pub status: StatusCode,
    /// The refusal's message.
    pub message: String,
}

/// Trait resolving custom domains, status page metadata, public dashboards, and first-account state.
#[async_trait]
pub trait FrontendDomainResolver: Send + Sync + fmt::Debug {
    /// Resolves custom domain type strictly from raw `Host` header (never `X-Forwarded-Host`):
    /// Node's `CustomDomainResolutionCache.resolve` of the host - `None` where no page claims
    /// it, or it could not be told.
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind>;

    /// Loads status page metadata by ID (`is_preview_path`: the id a `/status-page/<id>` path
    /// names) or by the host the page was asked for at, as Node's `getStatusPageData` reads
    /// it ([`crate::public_pages::request_hostname`] of the `Host` header): a page,
    /// one that says no page answers (`is_archived_or_missing`: Node's
    /// `PUBLIC_PAGE_NOT_FOUND`, a 404), or `None` where nothing names a page or it could not
    /// be looked up (Node renders its defaults, [`StatusPageDocumentMeta::not_found`]'s,
    /// with a 200).
    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta>;

    /// Loads public dashboard metadata by ID (`is_preview_path`: the id a
    /// `/public-dashboard/<id>` path names) or the host it was asked for at (Node's
    /// `getPublicDashboardData`), answering as [`Self::resolve_status_page`] does.
    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta>;

    /// The name of the form whose own domain `hostname` is, for the title of its page - or
    /// `None` when the visitor at `client_ip` would not be shown the form (Node's
    /// `FormService.getFormNameOnCustomDomain`).
    async fn form_name_on_custom_domain(
        &self,
        _hostname: &str,
        _client_ip: Option<&str>,
    ) -> Option<String> {
        None
    }

    /// Whether a status page's own header, footer and JavaScript are served at `raw_host`: a
    /// verified domain of the page's own (Node's `canServeStatusPageCustomizations`).
    async fn can_serve_status_page_customizations(
        &self,
        _raw_host: &str,
        _status_page_id: &str,
    ) -> bool {
        false
    }

    /// Returns `true` if a self-hosted installation has zero accounts yet (redirects `/accounts` to register).
    async fn needs_first_account_setup(&self) -> bool {
        false
    }

    /// The session `headers` carry, read as every route reads it. A resolver
    /// that reads no sessions finds none.
    async fn read_session(&self, _headers: &HeaderMap) -> Result<RequestSession, SessionReadError> {
        Ok(RequestSession::None)
    }

    /// Loads the data required to render a status page's RSS 2.0 feed (`/rss` or
    /// `/status-page/{id}/rss`). Returns `None` when no active status page answers
    /// (missing, archived, or blocked project).
    async fn load_status_page_rss_data(
        &self,
        _id_or_host: &str,
        _is_preview: bool,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageRssFeedData> {
        None
    }

    /// Loads the data required to render a status page's scheduled maintenance iCalendar feed
    /// (`/maintenance.ics` or `/status-page/{id}/maintenance.ics`, optionally scoped to a single
    /// `event_id` for `?event={uuid}`). Returns `None` when no active status page answers
    /// (missing, archived, or blocked project).
    async fn load_status_page_maintenance_calendar_data(
        &self,
        _id_or_host: &str,
        _is_preview: bool,
        _event_id: Option<&str>,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageMaintenanceFeedData> {
        None
    }
}

/// The access token a request carries, where Node's
/// `getAccessTokenFromExpressRequest` looks: the `user-token` cookie, then
/// an `Authorization: Bearer` header.
pub fn request_access_token(headers: &HeaderMap) -> Option<&str> {
    let from_cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find(|(name, value)| *name == "user-token" && !value.is_empty())
        .map(|(_, value)| value);
    let from_bearer = || {
        let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
        value
            .strip_prefix("Bearer ")
            .filter(|token| !token.is_empty())
    };
    from_cookie.or_else(from_bearer)
}

/// Default in-memory domain resolver for standalone / test setups.
#[derive(Debug, Default)]
pub struct InMemoryFrontendResolver {
    /// Custom domain map (`lowercase host -> CustomDomainKind`).
    pub custom_domains: HashMap<String, CustomDomainKind>,
    /// Status page records (`id or host -> StatusPageDocumentMeta`).
    pub status_pages: HashMap<String, StatusPageDocumentMeta>,
    /// Public dashboard records (`id or host -> PublicDashboardDocumentMeta`).
    pub public_dashboards: HashMap<String, PublicDashboardDocumentMeta>,
    /// Whether first-account setup redirect is active.
    pub first_account_setup: bool,
    /// Live sessions by access token; any other token is invalid.
    pub sessions: HashMap<String, RequestSession>,
    /// Why sessions cannot be read just now, if they cannot.
    pub session_read_error: Option<SessionReadError>,
    /// The names of the forms whose domains these are (`lowercase host -> name`), shown to
    /// every visitor.
    pub form_names: HashMap<String, String>,
    /// The status pages whose own code is served on these hosts (`lowercase host -> id`).
    pub customization_hosts: HashMap<String, String>,
    /// Optional explicit RSS feed datasets (`id or host -> StatusPageRssFeedData`).
    pub rss_feeds: HashMap<String, StatusPageRssFeedData>,
    /// Optional explicit maintenance calendar datasets (`id or host -> StatusPageMaintenanceFeedData`).
    pub maintenance_calendars: HashMap<String, StatusPageMaintenanceFeedData>,
}

#[async_trait]
impl FrontendDomainResolver for InMemoryFrontendResolver {
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind> {
        let host = normalize_hostname(raw_host);
        self.custom_domains.get(&host).cloned()
    }

    /// A page it knows, by its id or a host; none for an empty name; and for any other
    /// name, that no page answers.
    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        let key = normalize_hostname(id_or_host);
        let known = self.status_pages.get(&key);
        let known = known.or_else(|| self.status_pages.get(id_or_host)).cloned();
        (!key.is_empty()).then(|| known.unwrap_or_else(StatusPageDocumentMeta::not_found))
    }

    /// A dashboard it knows, answered as [`Self::resolve_status_page`] answers a page.
    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        let key = normalize_hostname(id_or_host);
        let known = self.public_dashboards.get(&key);
        let known = known
            .or_else(|| self.public_dashboards.get(id_or_host))
            .cloned();
        (!key.is_empty()).then(|| known.unwrap_or_else(PublicDashboardDocumentMeta::not_found))
    }

    async fn form_name_on_custom_domain(
        &self,
        hostname: &str,
        _client_ip: Option<&str>,
    ) -> Option<String> {
        self.form_names.get(&normalize_hostname(hostname)).cloned()
    }

    async fn can_serve_status_page_customizations(
        &self,
        raw_host: &str,
        status_page_id: &str,
    ) -> bool {
        self.customization_hosts
            .get(&normalize_hostname(raw_host))
            .is_some_and(|id| id.eq_ignore_ascii_case(status_page_id))
    }

    async fn needs_first_account_setup(&self) -> bool {
        self.first_account_setup
    }

    async fn read_session(&self, headers: &HeaderMap) -> Result<RequestSession, SessionReadError> {
        let Some(token) = request_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        if let Some(error) = &self.session_read_error {
            return Err(error.clone());
        }
        Ok(self
            .sessions
            .get(token)
            .copied()
            .unwrap_or(RequestSession::Invalid))
    }

    async fn load_status_page_rss_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageRssFeedData> {
        let key = normalize_hostname(id_or_host);
        if key.is_empty() {
            return None;
        }
        let meta = self
            .status_pages
            .get(&key)
            .or_else(|| self.status_pages.get(id_or_host));
        if meta.is_some_and(|m| m.is_archived_or_missing) {
            return None;
        }
        let direct = self
            .rss_feeds
            .get(&key)
            .or_else(|| self.rss_feeds.get(id_or_host))
            .or_else(|| {
                meta.and_then(|m| {
                    let norm_id = normalize_hostname(&m.id);
                    self.rss_feeds
                        .get(&norm_id)
                        .or_else(|| self.rss_feeds.get(&m.id))
                })
            })
            .cloned();
        if let Some(mut data) = direct {
            if is_preview {
                data.is_search_engine_indexing_enabled = false;
            }
            if !data.can_read() {
                data.incidents.clear();
                data.episodes.clear();
                data.announcements.clear();
                data.scheduled_maintenances.clear();
            }
            return Some(data);
        }
        let meta = meta?;
        Some(StatusPageRssFeedData {
            status_page_id: if is_preview {
                id_or_host.to_string()
            } else {
                meta.id.clone()
            },
            title: meta.title.clone(),
            description: meta.description.clone(),
            is_search_engine_indexing_enabled: !is_preview && meta.allow_search_engine_indexing,
            is_open_to_everyone: meta.is_open_to_everyone,
            ..StatusPageRssFeedData::default()
        })
    }

    async fn load_status_page_maintenance_calendar_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        event_id: Option<&str>,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageMaintenanceFeedData> {
        let key = normalize_hostname(id_or_host);
        if key.is_empty() {
            return None;
        }
        let meta = self
            .status_pages
            .get(&key)
            .or_else(|| self.status_pages.get(id_or_host));
        if meta.is_some_and(|m| m.is_archived_or_missing) {
            return None;
        }
        let direct = self
            .maintenance_calendars
            .get(&key)
            .or_else(|| self.maintenance_calendars.get(id_or_host))
            .or_else(|| {
                meta.and_then(|m| {
                    let norm_id = normalize_hostname(&m.id);
                    self.maintenance_calendars
                        .get(&norm_id)
                        .or_else(|| self.maintenance_calendars.get(&m.id))
                })
            })
            .cloned();
        if let Some(mut data) = direct {
            if !data.can_read() || !data.shows_maintenance {
                data.events.clear();
            } else if let Some(eid) = event_id {
                let wanted = eid.trim().to_ascii_lowercase();
                data.events
                    .retain(|ev| ev.id.trim().to_ascii_lowercase() == wanted);
            }
            return Some(data);
        }
        let meta = meta?;
        Some(StatusPageMaintenanceFeedData {
            status_page_id: if is_preview {
                id_or_host.to_string()
            } else {
                meta.id.clone()
            },
            page_title: meta.title.clone(),
            is_open_to_everyone: meta.is_open_to_everyone,
            shows_maintenance: true,
            ..StatusPageMaintenanceFeedData::default()
        })
    }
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
    /// Rate limiter protecting RSS feeds.
    pub rss_limiter: Arc<EdgeRateLimiter>,
    /// What the maintenance calendars' requests are counted by, per page and address, with the
    /// on-call calendars' limits.
    pub calendar_limits: OnCallCalendarFeedRateLimit,
}

/// The maintenance calendar a request names, as it is counted
/// (`StatusPageMaintenanceCalendarFeed.getRateLimitKey`): a short hash, so a host name never
/// becomes a raw key.
fn calendar_limit_key(id_or_host: &str) -> String {
    let page = id_or_host.trim().to_lowercase();
    if page.is_empty() {
        return "none".to_string();
    }
    let digest = hex::encode(Sha256::digest(page.as_bytes()));
    format!("s:{}", digest.get(..16).unwrap_or_default())
}

impl SpaHostState {
    /// Renders the served `env.js` payload, its JSON plain as getFrontendEnvironmentScript
    /// writes it: a script file of its own, no HTML around it.
    pub fn render_env_js(&self) -> String {
        frontend_environment_script(&self.public_env_json().to_string())
    }

    /// The same script written into a page's HTML (getInlineFrontendEnvironmentScript): its
    /// JSON escaped for the `<script>` element it is in.
    fn render_inline_env_js(&self) -> String {
        frontend_environment_script(&inline_script_json(&self.public_env_json()))
    }

    /// The public environment as a JSON object.
    fn public_env_json(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.config
                .public_env
                .iter()
                .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
                .collect(),
        )
    }

    /// Node's `ensureMasterAdminPageAccess`: the admin dashboard's page is
    /// refused to a session read as not a master admin's, and with the
    /// error when the session cannot be read. With no session, or an
    /// expired one, the page loads, and the app signs in or renews.
    async fn admin_page_refusal(&self, headers: &HeaderMap) -> Option<Response> {
        let (status, message) = match self.resolver.read_session(headers).await {
            Ok(RequestSession::Signed {
                is_master_admin: false,
            }) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                NOT_A_MASTER_ADMIN_MESSAGE.to_string(),
            ),
            Ok(_) => return None,
            Err(error) => (error.status, error.message),
        };
        let mut refusal_headers = HeaderMap::new();
        Self::apply_private_spa_headers(&mut refusal_headers);
        let body = serde_json::json!({ "message": message });
        Some((status, refusal_headers, axum::Json(body)).into_response())
    }

    fn apply_private_spa_headers(headers: &mut HeaderMap) {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store, must-revalidate"),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            HeaderName::from_static("x-xss-protection"),
            HeaderValue::from_static("1; mode=block"),
        );
    }

    /// A page of `app`'s: the environment, the Tailwind stylesheet its build compiled (Tailwind's
    /// runtime where it compiled none or `force_tailwind_runtime` is set) and the entry script its
    /// build named, as the app's `views/index.ejs` takes `tailwindStylesheetHref` and
    /// `entryScriptSrc`.
    fn render_spa_html(
        &self,
        app: SpaApp,
        app_id: &str,
        title: &str,
        lang_dir: (&str, &str),
        extra_head: &str,
        extra_script: &str,
    ) -> String {
        self.render_spa_html_with_runtime(
            app,
            app_id,
            title,
            lang_dir,
            extra_head,
            extra_script,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_spa_html_with_runtime(
        &self,
        app: SpaApp,
        app_id: &str,
        title: &str,
        (lang, dir): (&str, &str),
        extra_head: &str,
        extra_script: &str,
        force_tailwind_runtime: bool,
    ) -> String {
        let env_js = self.render_inline_env_js();
        let safe_title = escape_html(title);
        let prefix = app.route_prefix();
        let dist = self
            .config
            .app_public_dirs
            .get(&app)
            .map(|public| public.join("dist"));
        let stylesheet = if force_tailwind_runtime {
            None
        } else {
            dist.as_deref()
                .and_then(|dist| tailwind_stylesheet_href(dist, prefix))
        };
        let styles = match stylesheet {
            Some(href) => {
                format!(r#"<link rel="stylesheet" href="{href}" data-oneuptime-tailwind>"#)
            }
            None => format!(
                r#"<script src="{prefix}/assets/js/{TAILWIND_RUNTIME_FILE}"></script><script src="{prefix}/assets/js/tailwind-reading-direction.js"></script>"#
            ),
        };
        let entry = escape_html(&entry_script_src(dist.as_deref(), prefix));
        format!(
            r#"<!DOCTYPE html><html lang="{lang}" dir="{dir}"><head><meta charset="utf-8"><title>{safe_title}</title>{extra_head}<script>{env_js}</script>{extra_script}{styles}</head><body><div id="root" data-app="{app_id}"></div><script type="module" src="{entry}"></script></body></html>"#
        )
    }

    /// Serves a static file under `/<app>/dist/*` or `/<app>/assets/*`.
    /// Missing files ALWAYS answer `404 text/plain` with `Cache-Control: no-store` (NEVER SPA HTML).
    pub fn serve_spa_static_file(
        &self,
        app: SpaApp,
        host: &str,
        full_path: &str,
        accept_encoding: Option<&str>,
    ) -> Response {
        let is_primary = is_primary_host(Some(host), &self.config.primary_host);
        if app.primary_host_only() && !app.static_files_on_every_host() && !is_primary {
            return missing_static_file_response();
        }
        let prefix = app.route_prefix();
        let rel = full_path
            .strip_prefix(prefix)
            .unwrap_or(full_path)
            .trim_start_matches('/');
        let Some(root) = self.config.app_public_dirs.get(&app) else {
            return missing_static_file_response();
        };

        let is_hashed_immutable = static_asset_cache_key(host, full_path).is_some();
        let cache_control = if is_hashed_immutable {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=0, must-revalidate"
        };

        // Try precompressed sibling first for compressible extensions
        if let Some(mut resp) = serve_precompressed_file(root, rel, accept_encoding, cache_control)
        {
            if is_hashed_immutable {
                apply_static_asset_headers(resp.status(), resp.headers_mut(), is_primary);
            } else {
                resp.headers_mut().insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
            }
            return resp;
        }

        // Serve non-compressible files (e.g. woff2/png) directly if safely inside root
        let Some(path) = safe_join(root, rel) else {
            return missing_static_file_response();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return missing_static_file_response();
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type_for_path(&path)),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        );
        if is_hashed_immutable {
            apply_static_asset_headers(StatusCode::OK, &mut headers, is_primary);
        } else {
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
        }
        (StatusCode::OK, headers, Bytes::from(bytes)).into_response()
    }

    /// Handles a request for a specific SPA path or custom-domain fallback (GET semantics).
    pub async fn handle_request(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        self.handle_request_with_method(&Method::GET, headers, uri, client_ip)
            .await
    }

    /// Handles a request with its HTTP method (`GET` / `HEAD`), preserving headers and status
    /// while stripping the response body on `HEAD`.
    pub async fn handle_request_with_method(
        &self,
        method: &Method,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        let response = self.dispatch_request(headers, uri, client_ip).await;
        if method == Method::HEAD {
            let (parts, _body) = response.into_parts();
            return Response::from_parts(parts, Body::empty());
        }
        response
    }

    /// Handles status page RSS, maintenance calendar (`.ics`), and status page /
    /// public dashboard `llms.txt` routes (`/rss`, `/maintenance.ics`, `/llms.txt`,
    /// `/status-page/{id}/{rss,maintenance.ics,llms.txt}`,
    /// `/public-dashboard/{id}/llms.txt`). Returns `None` for any non-feed path or
    /// non-GET/HEAD method.
    pub async fn handle_feed_request(
        &self,
        method: &Method,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Option<Response> {
        if method != Method::GET && method != Method::HEAD {
            return None;
        }
        let raw_host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let is_primary = is_primary_host(Some(raw_host), &self.config.primary_host);
        let response = self
            .dispatch_feed_request(headers, uri, raw_host, is_primary, client_ip)
            .await?;
        if method == Method::HEAD {
            let (parts, _body) = response.into_parts();
            return Some(Response::from_parts(parts, Body::empty()));
        }
        Some(response)
    }

    async fn dispatch_feed_request(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        raw_host: &str,
        is_primary: bool,
        client_ip: IpAddr,
    ) -> Option<Response> {
        let path = uri.path();
        match path {
            // The page is the one the host names, as Node's page data reads it.
            "/rss" => {
                let hostname = crate::public_pages::request_hostname(raw_host);
                return Some(
                    self.handle_rss(headers, uri, raw_host, hostname, false, client_ip)
                        .await,
                );
            }
            "/maintenance.ics" => {
                let hostname = crate::public_pages::request_hostname(raw_host);
                return Some(
                    self.handle_maintenance_ics(headers, uri, raw_host, hostname, false, client_ip)
                        .await,
                );
            }
            "/llms.txt" => {
                return Some(
                    self.handle_root_llms_txt(headers, raw_host, is_primary)
                        .await,
                );
            }
            _ => {}
        }

        // Subpath status-page / public-dashboard feeds & llms.txt
        if let Some(rest) = path.strip_prefix("/status-page/") {
            if let Some(id) = rest.strip_suffix("/rss") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_rss(headers, uri, raw_host, id, true, client_ip)
                            .await,
                    );
                }
            }
            if let Some(id) = rest.strip_suffix("/maintenance.ics") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_maintenance_ics(headers, uri, raw_host, id, true, client_ip)
                            .await,
                    );
                }
            }
            if let Some(id) = rest.strip_suffix("/llms.txt") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_status_page_llms_txt(headers, raw_host, id, true)
                            .await,
                    );
                }
            }
        }
        if let Some(rest) = path.strip_prefix("/public-dashboard/") {
            if let Some(id) = rest.strip_suffix("/llms.txt") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_public_dashboard_llms_txt(headers, raw_host, id, true)
                            .await,
                    );
                }
            }
        }
        None
    }

    async fn dispatch_request(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        let path = uri.path();
        // FormDomainPage & host dispatch strictly use raw `Host` header — NEVER `X-Forwarded-Host`!
        let raw_host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let is_primary = is_primary_host(Some(raw_host), &self.config.primary_host);
        let accept_encoding = headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok());

        // Root static/feed/discovery endpoints
        match path {
            "/manifest.json" => return self.handle_manifest().await,
            "/service-worker.js" | "/sw.js" => return self.handle_service_worker(),
            "/browserconfig.xml" => return self.handle_browserconfig(),
            _ => {}
        }

        if let Some(feed_resp) = self
            .dispatch_feed_request(headers, uri, raw_host, is_primary, client_ip)
            .await
        {
            return feed_resp;
        }

        // Direct SPA prefix dispatch
        for app in [
            SpaApp::Accounts,
            SpaApp::Dashboard,
            SpaApp::Admin,
            SpaApp::StatusPage,
            SpaApp::PublicDashboard,
        ] {
            let prefix = app.route_prefix();
            if path == format!("{prefix}/env.js") {
                if app.primary_host_only() && !app.static_files_on_every_host() && !is_primary {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return self.env_js_response();
            }
            if is_frontend_static_file_path(prefix, path) {
                return self.serve_spa_static_file(app, raw_host, path, accept_encoding);
            }
            if path == prefix || path.starts_with(&format!("{prefix}/")) {
                return self
                    .handle_spa_document(app, headers, path, raw_host, is_primary)
                    .await;
            }
        }

        // Primary host `/` fallback to Dashboard when !billing_enabled
        if is_primary {
            if should_skip_dashboard_fallback_route(path) {
                return (
                    StatusCode::NOT_FOUND,
                    [(header::CACHE_CONTROL, "no-store")],
                    "Not Found",
                )
                    .into_response();
            }
            return self
                .handle_spa_document(SpaApp::Dashboard, headers, path, raw_host, true)
                .await;
        }

        // Custom-domain fallback dispatch:
        // 1. Skip reserved prefixes
        if should_skip_status_page_domain_fallback_route(path) {
            return (
                StatusCode::NOT_FOUND,
                [(header::CACHE_CONTROL, "no-store")],
                "Not Found",
            )
                .into_response();
        }
        // 2. Custom-domain missing /dist/* or /assets/* -> 404 text/plain no-store
        if path.starts_with("/dist/") || path.starts_with("/assets/") {
            return self.serve_spa_static_file(
                SpaApp::StatusPage,
                raw_host,
                &format!("/status-page{path}"),
                accept_encoding,
            );
        }
        // 3. Dispatch order: DashboardDomain -> FormDomain (raw Host only!) -> StatusPage
        // (Frontend/Index.ts). A form's page is served at a raw Host `getRequestHost` reads as
        // a host - any other is the status page's - and each page is looked up by the host it
        // is asked for at, as Node's page data reads it.
        let hostname = crate::public_pages::request_hostname(raw_host);
        let kind = self.resolver.resolve_custom_domain(raw_host).await;
        let form_host = match kind {
            Some(CustomDomainKind::FormDomain) => {
                ou_http_kit::request_host::normalize_request_host(raw_host)
            }
            _ => None,
        };
        match (kind, form_host) {
            (Some(CustomDomainKind::DashboardDomain { .. }), _) => {
                self.render_public_dashboard_document(hostname, false).await
            }
            (_, Some(form_host)) => {
                let client_ip = client_ip.to_string();
                let title = self
                    .resolver
                    .form_name_on_custom_domain(&form_host, Some(&client_ip))
                    .await
                    .unwrap_or(form_host);
                self.render_form_domain_document(&title)
            }
            _ => {
                self.render_status_page_document(raw_host, hostname, path, false)
                    .await
            }
        }
    }

    fn request_protocol(&self, headers: &HeaderMap) -> &str {
        match headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
        {
            Some(p) if p.eq_ignore_ascii_case("https") => "https",
            Some(p) if p.eq_ignore_ascii_case("http") => "http",
            _ => self.config.http_protocol.as_str(),
        }
    }

    fn request_host_authority<'a>(&'a self, raw_host: &'a str) -> &'a str {
        let trimmed = raw_host.trim();
        if trimmed.is_empty() {
            self.config.primary_host.as_str()
        } else {
            trimmed
        }
    }

    async fn current_product_name(&self) -> String {
        let branding = self.branding.current_branding().await;
        branding
            .as_ref()
            .map_or(
                DEFAULT_PRODUCT_NAME,
                ProductBranding::effective_product_name,
            )
            .to_string()
    }

    /// `env.js` (`sendFrontendEnvironmentResponse`): JavaScript, kept by no browser or cache.
    fn env_js_response(&self) -> Response {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/javascript"),
                (header::CACHE_CONTROL, FRONTEND_ENVIRONMENT_CACHE_CONTROL),
                (header::PRAGMA, "no-cache"),
                (header::EXPIRES, "0"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            self.render_env_js(),
        )
            .into_response()
    }

    async fn handle_manifest(&self) -> Response {
        let branding = self.branding.current_branding().await;
        if let Some(branded) =
            apply_product_branding_to_manifest(&self.config.base_manifest, branding.as_ref())
        {
            let body = branded.to_string();
            return (
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        "application/manifest+json; charset=utf-8",
                    ),
                    (header::CACHE_CONTROL, "private, no-store, max-age=0"),
                ],
                body,
            )
                .into_response();
        }
        let body = self.config.base_manifest.to_string();
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/manifest+json; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            body,
        )
            .into_response()
    }

    fn handle_service_worker(&self) -> Response {
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/javascript; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            self.config.service_worker_js.clone(),
        )
            .into_response()
    }

    fn handle_browserconfig(&self) -> Response {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            self.config.browserconfig_xml.clone(),
        )
            .into_response()
    }

    async fn handle_rss(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
        client_ip: IpAddr,
    ) -> Response {
        if !self.rss_limiter.check(client_ip, Instant::now()) {
            return EdgeRateLimiter::too_many_requests_response();
        }
        let Some(data) = self
            .resolver
            .load_status_page_rss_data(id_or_host, is_preview, headers, Some(client_ip))
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        };

        let protocol = self.request_protocol(headers);
        let host = self.request_host_authority(raw_host);
        let status_page_id = if is_preview {
            id_or_host
        } else if !data.status_page_id.is_empty() {
            data.status_page_id.as_str()
        } else {
            id_or_host
        };
        let base_url = if is_preview {
            format!("{protocol}://{host}/status-page/{status_page_id}")
        } else {
            format!("{protocol}://{host}")
        };
        let feed_url = format!("{protocol}://{host}{}", uri.path());
        let built_at = data.deterministic_build_date();
        let xml = render_status_page_rss_xml(&data, &base_url, &feed_url, built_at);
        let etag = rss_etag(&xml);

        let mut resp_headers = HeaderMap::new();
        if !data.is_search_engine_indexing_enabled || is_preview {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }

        if data.is_open_to_everyone {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL),
            );
            if let Ok(etag_val) = HeaderValue::from_str(&etag) {
                resp_headers.insert(header::ETAG, etag_val);
            }
            if if_none_match_matches(headers, &etag) {
                return (StatusCode::NOT_MODIFIED, resp_headers, Body::empty()).into_response();
            }
        } else {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(PRIVATE_FEED_CACHE_CONTROL),
            );
        }

        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/rss+xml; charset=utf-8"),
        );
        (StatusCode::OK, resp_headers, xml).into_response()
    }

    async fn handle_maintenance_ics(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
        client_ip: IpAddr,
    ) -> Response {
        let calendar = calendar_limit_key(id_or_host);
        let address = client_ip.to_string();
        if let Some(refused) = self.calendar_limits.enforce(&calendar, &address).await {
            return refused;
        }
        let requested_event = match parse_maintenance_event_query(uri) {
            MaintenanceEventQuery::All => None,
            MaintenanceEventQuery::Event(id) => Some(id),
            MaintenanceEventQuery::Invalid => {
                return public_text_error_response(
                    StatusCode::NOT_FOUND,
                    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
                    "noindex",
                );
            }
        };

        let Some(mut data) = self
            .resolver
            .load_status_page_maintenance_calendar_data(
                id_or_host,
                is_preview,
                requested_event.as_deref(),
                headers,
                Some(client_ip),
            )
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                STATUS_PAGE_CALENDAR_NOT_FOUND_MESSAGE,
                "noindex, nofollow",
            );
        };

        let disposition = if let Some(ref event_id) = requested_event {
            if !data.can_read() {
                return public_text_error_response(
                    StatusCode::UNAUTHORIZED,
                    STATUS_PAGE_CALENDAR_SIGN_IN_MESSAGE,
                    "noindex",
                );
            }
            if !data.shows_maintenance {
                return public_text_error_response(
                    StatusCode::NOT_FOUND,
                    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
                    "noindex",
                );
            }
            let matched = data
                .events
                .iter()
                .find(|ev| ev.id.trim().eq_ignore_ascii_case(event_id))
                .cloned();
            let Some(event) = matched else {
                return public_text_error_response(
                    StatusCode::NOT_FOUND,
                    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
                    "noindex",
                );
            };
            data.events = vec![event];
            data.is_truncated = false;
            data.empty_reason = None;
            format!("attachment; filename=\"scheduled-maintenance-{event_id}.ics\"")
        } else {
            format!("inline; filename=\"{MAINTENANCE_CALENDAR_FILE_NAME}\"")
        };

        let protocol = self.request_protocol(headers);
        let host = self.request_host_authority(raw_host);
        let status_page_id = if is_preview {
            id_or_host
        } else if !data.status_page_id.is_empty() {
            data.status_page_id.as_str()
        } else {
            id_or_host
        };
        let base_url = if is_preview {
            format!("{protocol}://{host}/status-page/{status_page_id}")
        } else {
            format!("{protocol}://{host}")
        };
        let product_name = self.current_product_name().await;
        let last_modified = data.deterministic_last_modified();
        let ics =
            render_status_page_maintenance_ics(&data, &base_url, &product_name, last_modified);
        let etag = calendar_etag(&ics);
        let expires_at =
            Utc::now() + Duration::seconds(MAINTENANCE_CALENDAR_RESPONSE_MAX_AGE_SECONDS);

        let mut resp_headers = HeaderMap::new();
        if let Ok(disp_val) = HeaderValue::from_str(&disposition) {
            resp_headers.insert(header::CONTENT_DISPOSITION, disp_val);
        }
        resp_headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        resp_headers.insert(
            HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );

        if data.is_open_to_everyone {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(MAINTENANCE_CALENDAR_CACHE_CONTROL),
            );
            if let Ok(exp_val) = HeaderValue::from_str(&format_rfc2822_utc(expires_at)) {
                resp_headers.insert(header::EXPIRES, exp_val);
            }
            if let Ok(etag_val) = HeaderValue::from_str(&etag) {
                resp_headers.insert(header::ETAG, etag_val);
            }
            if let Ok(lm_val) = HeaderValue::from_str(&format_rfc2822_utc(last_modified)) {
                resp_headers.insert(header::LAST_MODIFIED, lm_val);
            }
            if if_none_match_matches(headers, &etag) {
                return (StatusCode::NOT_MODIFIED, resp_headers, Body::empty()).into_response();
            }
        } else {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(PRIVATE_FEED_CACHE_CONTROL),
            );
        }

        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/calendar; charset=utf-8"),
        );
        (StatusCode::OK, resp_headers, ics).into_response()
    }

    async fn handle_root_llms_txt(
        &self,
        headers: &HeaderMap,
        raw_host: &str,
        is_primary: bool,
    ) -> Response {
        let hostname = crate::public_pages::request_hostname(raw_host);
        if !hostname.is_empty()
            && !is_primary
            && matches!(
                self.resolver.resolve_custom_domain(raw_host).await,
                Some(CustomDomainKind::DashboardDomain { .. })
            )
        {
            return self
                .handle_public_dashboard_llms_txt(headers, raw_host, hostname, false)
                .await;
        }
        self.handle_status_page_llms_txt(headers, raw_host, hostname, false)
            .await
    }

    async fn handle_status_page_llms_txt(
        &self,
        headers: &HeaderMap,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
    ) -> Response {
        let Some(meta) = self
            .resolver
            .resolve_status_page(id_or_host, is_preview)
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        };
        if meta.is_archived_or_missing {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        }

        let protocol = self.request_protocol(headers);
        let host = self.request_host_authority(raw_host);
        let status_page_id = if is_preview {
            id_or_host
        } else if !meta.id.is_empty() {
            meta.id.as_str()
        } else {
            id_or_host
        };
        let base_url = if is_preview {
            format!("{protocol}://{host}/status-page/{status_page_id}")
        } else {
            format!("{protocol}://{host}")
        };
        let rss_feed_url = format!("{base_url}/rss");
        let overview_api_url =
            format!("{protocol}://{host}/status-page-api/overview/{status_page_id}");
        let product_name = self.current_product_name().await;
        let body = render_status_page_llms_txt(
            &meta.title,
            &product_name,
            &rss_feed_url,
            &overview_api_url,
        );

        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(LLMS_TXT_CACHE_CONTROL),
        );
        if !meta.allow_search_engine_indexing || is_preview {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }
        (StatusCode::OK, resp_headers, body).into_response()
    }

    async fn handle_public_dashboard_llms_txt(
        &self,
        headers: &HeaderMap,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
    ) -> Response {
        let Some(meta) = self
            .resolver
            .resolve_public_dashboard(id_or_host, is_preview)
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Dashboard not found",
                "noindex, nofollow",
            );
        };
        if meta.is_private_or_missing {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Dashboard not found",
                "noindex, nofollow",
            );
        }

        let protocol = self.request_protocol(headers);
        let host = self.request_host_authority(raw_host);
        let dashboard_id = if is_preview {
            id_or_host
        } else if !meta.id.is_empty() {
            meta.id.as_str()
        } else {
            id_or_host
        };
        let overview_api_url =
            format!("{protocol}://{host}/public-dashboard-api/overview/{dashboard_id}");
        let product_name = self.current_product_name().await;
        let body = render_public_dashboard_llms_txt(&meta.title, &product_name, &overview_api_url);

        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(LLMS_TXT_CACHE_CONTROL),
        );
        (StatusCode::OK, resp_headers, body).into_response()
    }

    async fn handle_spa_document(
        &self,
        app: SpaApp,
        headers: &HeaderMap,
        path: &str,
        raw_host: &str,
        is_primary: bool,
    ) -> Response {
        if app.primary_host_only() && !is_primary {
            return StatusCode::NOT_FOUND.into_response();
        }

        let branding = self.branding.current_branding().await;
        let product_name = branding.as_ref().map_or(
            DEFAULT_PRODUCT_NAME,
            ProductBranding::effective_product_name,
        );

        match app {
            SpaApp::Accounts => {
                if !self.config.billing_enabled
                    && path == "/accounts"
                    && self.resolver.needs_first_account_setup().await
                {
                    return (
                        StatusCode::FOUND,
                        [(header::LOCATION, "/accounts/register")],
                    )
                        .into_response();
                }
                let html = self.render_spa_html(
                    SpaApp::Accounts,
                    "accounts",
                    &format!("{product_name} Accounts"),
                    ("en", "ltr"),
                    "",
                    "",
                );
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                Self::apply_private_spa_headers(&mut resp_headers);
                (StatusCode::OK, resp_headers, html).into_response()
            }
            SpaApp::Dashboard => {
                let html = self.render_spa_html(
                    SpaApp::Dashboard,
                    "dashboard",
                    &format!("{product_name} Dashboard"),
                    ("en", "ltr"),
                    "",
                    "",
                );
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                Self::apply_private_spa_headers(&mut resp_headers);
                (StatusCode::OK, resp_headers, html).into_response()
            }
            SpaApp::Admin => {
                if let Some(refusal) = self.admin_page_refusal(headers).await {
                    return refusal;
                }
                let html = self.render_spa_html(
                    SpaApp::Admin,
                    "admin",
                    &format!("{product_name} Admin"),
                    ("en", "ltr"),
                    "",
                    "",
                );
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                Self::apply_private_spa_headers(&mut resp_headers);
                (StatusCode::OK, resp_headers, html).into_response()
            }
            SpaApp::StatusPage => {
                // A preview link names its page (`isStatusPagePreviewPath`); else the host does.
                // Bare `/status-page` (without a trailing slash) names no page, just like `/status-page/`.
                let (id_or_host, is_preview) = match path.strip_prefix("/status-page/") {
                    Some(rest) => (rest.split('/').next().unwrap_or_default(), true),
                    None if path == "/status-page" => ("", true),
                    None => (crate::public_pages::request_hostname(raw_host), false),
                };
                self.render_status_page_document(raw_host, id_or_host, path, is_preview)
                    .await
            }
            SpaApp::PublicDashboard => {
                // Bare `/public-dashboard` (without a trailing slash) names no dashboard, just like `/public-dashboard/`.
                let (id_or_host, is_preview) = match path.strip_prefix("/public-dashboard/") {
                    Some(rest) => (rest.split('/').next().unwrap_or_default(), true),
                    None if path == "/public-dashboard" => ("", true),
                    None => (crate::public_pages::request_hostname(raw_host), false),
                };
                self.render_public_dashboard_document(id_or_host, is_preview)
                    .await
            }
        }
    }

    async fn render_status_page_document(
        &self,
        raw_host: &str,
        id_or_host: &str,
        request_path: &str,
        is_preview_path: bool,
    ) -> Response {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store, max-age=0"),
        );
        // Apply fallback StatusPage CSP ONLY on /status-page* (shared origin).
        // Omitted on custom-domain `/` so isolated custom JS remains supported!
        if is_status_page_fallback_document_path(request_path) {
            resp_headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP),
            );
        }

        let resolved = self
            .resolver
            .resolve_status_page(id_or_host, is_preview_path)
            .await;

        let dist_dir = self
            .config
            .app_public_dirs
            .get(&SpaApp::StatusPage)
            .map(|public| public.join("dist"));
        let force_runtime = if dist_dir
            .as_deref()
            .and_then(|d| tailwind_stylesheet_href(d, SpaApp::StatusPage.route_prefix()))
            .is_some()
        {
            let sheet_classes = dist_dir.as_deref().and_then(read_frontend_tailwind_classes);
            status_page_loads_tailwind_runtime(
                self.resolver.as_ref(),
                (!raw_host.is_empty()).then_some(raw_host),
                &self.config.primary_host,
                is_preview_path,
                resolved.as_ref(),
                sheet_classes.as_ref(),
            )
            .await
        } else {
            false
        };

        // No page data - nothing names a page, or it could not be read - renders Node's
        // defaults: a 200, kept out of search results only on a preview link.
        let meta =
            resolved.unwrap_or_else(|| StatusPageDocumentMeta {
                allow_search_engine_indexing:
                    crate::public_pages::is_search_engine_indexing_allowed(is_preview_path, None),
                is_archived_or_missing: false,
                ..StatusPageDocumentMeta::not_found()
            });

        if meta.is_archived_or_missing {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
            let html = self.render_spa_html_with_runtime(
                SpaApp::StatusPage,
                "status-page",
                "Status Page Not Found",
                ("en", "ltr"),
                "",
                "",
                force_runtime,
            );
            return (StatusCode::NOT_FOUND, resp_headers, html).into_response();
        }

        // Node writes the header only to keep a page out of search results
        // (`applyStatusPageRobotsHeader`).
        if !meta.allow_search_engine_indexing || is_preview_path {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }

        let safe_bootstrap = meta
            .bootstrap
            .as_ref()
            .map_or_else(|| "null".to_string(), StatusPageBootstrap::script_json);
        let extra_head = format!(
            r#"<meta name="oneuptime-theme" content="{}"><meta name="oneuptime-visual-theme" content="{}">"#,
            escape_html(&meta.theme),
            escape_html(&meta.visual_theme)
        );
        let extra_script =
            format!(r#"<script>window.STATUS_PAGE_BOOTSTRAP = {safe_bootstrap};</script>"#);
        let html = self.render_spa_html_with_runtime(
            SpaApp::StatusPage,
            "status-page",
            &meta.title,
            (&meta.lang, &meta.dir),
            &extra_head,
            &extra_script,
            force_runtime,
        );
        (StatusCode::OK, resp_headers, html).into_response()
    }

    async fn render_public_dashboard_document(
        &self,
        id_or_host: &str,
        is_preview: bool,
    ) -> Response {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store, max-age=0"),
        );
        // No dashboard data renders Node's defaults, a 200.
        let meta = self
            .resolver
            .resolve_public_dashboard(id_or_host, is_preview)
            .await
            .unwrap_or_else(|| PublicDashboardDocumentMeta {
                is_private_or_missing: false,
                ..PublicDashboardDocumentMeta::not_found()
            });
        if meta.is_private_or_missing {
            // No dashboard answers on this link: the app still loads and says so, as a 404 kept
            // out of search results (applyPublicPageNotFound).
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
            let html = self.render_spa_html(
                SpaApp::PublicDashboard,
                "public-dashboard",
                "Dashboard Not Found",
                ("en", "ltr"),
                "",
                "",
            );
            return (StatusCode::NOT_FOUND, resp_headers, html).into_response();
        }
        let extra_head = format!(
            r#"<meta name="oneuptime-dashboard-theme" content="{}">"#,
            escape_html(&meta.theme)
        );
        let html = self.render_spa_html(
            SpaApp::PublicDashboard,
            "public-dashboard",
            &meta.title,
            ("en", "ltr"),
            &extra_head,
            "",
        );
        (StatusCode::OK, resp_headers, html).into_response()
    }

    fn render_form_domain_document(&self, title: &str) -> Response {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        Self::apply_private_spa_headers(&mut resp_headers);
        let html = self.render_spa_html(
            SpaApp::Accounts,
            "accounts-form-domain",
            title,
            ("en", "ltr"),
            "",
            "",
        );
        (StatusCode::OK, resp_headers, html).into_response()
    }
}

fn missing_static_file_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        "Not Found",
    )
        .into_response()
}

fn public_text_error_response(
    status: StatusCode,
    message: &'static str,
    robots_directive: &'static str,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static(robots_directive),
    );
    (status, headers, message).into_response()
}

enum MaintenanceEventQuery {
    All,
    Event(String),
    Invalid,
}

fn parse_maintenance_event_query(uri: &Uri) -> MaintenanceEventQuery {
    let Some(query) = uri.query() else {
        return MaintenanceEventQuery::All;
    };
    let Some((_, raw_val)) =
        url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "event")
    else {
        return MaintenanceEventQuery::All;
    };
    let trimmed = raw_val.trim();
    if trimmed.is_empty() {
        return MaintenanceEventQuery::All;
    }
    if is_uuid(trimmed) {
        MaintenanceEventQuery::Event(trimmed.to_ascii_lowercase())
    } else {
        MaintenanceEventQuery::Invalid
    }
}

/// `rel` under `root`, decoded as express.static decodes a file's address (`send`'s
/// decodeURIComponent): `None` for one that does not decode, holds a NUL, or names a dotfile or
/// nothing at all.
fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = crate::ingress::decode_uri_component(rel)?;
    if rel.contains('\0') {
        return None;
    }
    let segments: Vec<&str> = rel.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() || segments.iter().any(|s| s.starts_with('.')) {
        return None;
    }
    let mut joined = root.to_path_buf();
    for seg in segments {
        joined.push(seg);
    }
    joined.starts_with(root).then_some(joined)
}

// ============================================================================
// The frontends' environment (Common/Server/Utils/FrontendEnvironment.ts)
// ============================================================================

/// What a page or `env.js` that carries the environment may be kept as
/// (`FRONTEND_ENVIRONMENT_CACHE_CONTROL`).
pub const FRONTEND_ENVIRONMENT_CACHE_CONTROL: &str = "private, no-store, no-cache, must-revalidate";

/// Copied as they are (`FRONTEND_ENV_ALLOW_LIST`).
pub const FRONTEND_ENV_ALLOW_LIST: &[&str] = &[
    "NODE_ENV",
    "HTTP_PROTOCOL",
    "HOST",
    "BILLING_ENABLED",
    "BILLING_PUBLIC_KEY",
    "IS_ENTERPRISE_EDITION",
    "STRIPE_PUBLIC_KEY",
    "VAPID_PUBLIC_KEY",
    "VAPID_SUBJECT",
    "VERSION",
    "STATUS_PAGE_CNAME_RECORD",
    "DASHBOARD_CNAME_RECORD",
    "FORM_CNAME_RECORD",
    "ANALYTICS_KEY",
    "ANALYTICS_HOST",
    "GIT_SHA",
    "APP_VERSION",
    "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
    "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_BROWSER_INGESTION_KEY",
    "DISABLE_TELEMETRY",
    "SLACK_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_CLOUD",
    "ZOOM_APP_CLIENT_ID",
    "GOOGLE_MEET_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID",
    "GITHUB_APP_CLIENT_ID",
    "GITHUB_APP_NAME",
    "MICROSOFT_SIGN_IN_CLIENT_ID",
    "GOOGLE_SIGN_IN_CLIENT_ID",
    "CAPTCHA_ENABLED",
    "CAPTCHA_SITE_KEY",
    "INBOUND_EMAIL_DOMAIN",
    "DISABLE_INSTANCE_CHECK_IN",
    "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
];

/// Never copied, whatever their names (`FRONTEND_ENV_DENY_LIST`).
pub const FRONTEND_ENV_DENY_LIST: &[&str] = &[
    "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
    "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
];

/// Copied by the start of their names (`FRONTEND_ENV_ALLOW_PREFIXES`).
pub const FRONTEND_ENV_ALLOW_PREFIXES: &[&str] = &["SUBSCRIPTION_PLAN_", "PUBLIC_"];

/// Copied as `"true"` or `"false"` (`FRONTEND_SWITCHES`).
pub const FRONTEND_SWITCHES: &[&str] = &[
    "CAPTCHA_ENABLED",
    "DISABLE_INSTANCE_CHECK_IN",
    "DISABLE_TELEMETRY",
    "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
];

/// The browser-push public key's name, set only with its private key.
pub const VAPID_PUBLIC_KEY_SETTING: &str = "VAPID_PUBLIC_KEY";

/// Whether `name` is an OTLP exporter's headers variable, which carries a credential
/// (`FRONTEND_OTLP_HEADERS_PATTERN`,
/// `/^PUBLIC_(?:OTEL|OPENTELEMETRY)_EXPORTER_OTLP(?:_[A-Z0-9]+)*_HEADERS$/i`).
pub fn is_otlp_headers_variable(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let Some(rest) = [
        "PUBLIC_OTEL_EXPORTER_OTLP",
        "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP",
    ]
    .iter()
    .find_map(|prefix| upper.strip_prefix(prefix)) else {
        return false;
    };
    let Some(middle) = rest.strip_suffix("_HEADERS") else {
        return false;
    };
    middle.is_empty()
        || middle.strip_prefix('_').is_some_and(|words| {
            words
                .split('_')
                .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric()))
        })
}

/// Whether the frontends may read the variable `name` (`getFrontendEnvVars`).
pub fn is_frontend_variable(name: &str) -> bool {
    if FRONTEND_ENV_DENY_LIST.contains(&name) || is_otlp_headers_variable(name) {
        return false;
    }
    FRONTEND_ENV_ALLOW_LIST.contains(&name)
        || FRONTEND_ENV_ALLOW_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The names in this process's environment, which an [`EnvSource`] cannot list.
pub fn process_environment_names() -> Vec<String> {
    std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect()
}

/// The frontends' environment (`getFrontendEnvironmentVariables`) from `env`, whose names are
/// `names`: the allowed variables, every `PUBLIC_*` and `SUBSCRIPTION_PLAN_*` but the OTLP
/// headers, the switches as `"true"`/`"false"`, whether custom domains' certificates are free,
/// the edition (the Rust server loads no Enterprise Edition), the browser-push public key when
/// the environment sets the pair, and the install kind on a server without billing. A key kept
/// in the database (`InstanceVapidKey`) is the caller's to add.
pub fn frontend_environment(env: &EnvSource, names: &[String]) -> BTreeMap<String, String> {
    let mut variables = BTreeMap::new();
    for name in FRONTEND_ENV_ALLOW_LIST
        .iter()
        .map(|name| (*name).to_string())
        .chain(names.iter().cloned())
    {
        if let Some(value) = env.get(&name).filter(|_| is_frontend_variable(&name)) {
            variables.insert(name, value.to_string());
        }
    }
    variables.insert(
        "CUSTOM_DOMAIN_FREE_CERTIFICATES".to_string(),
        issues_free_custom_domain_certificates(env).to_string(),
    );
    let mut warnings = Vec::new();
    for name in FRONTEND_SWITCHES {
        if variables.contains_key(*name) {
            let on = env.parse_switch(name, false, false, &mut warnings);
            variables.insert((*name).to_string(), on.to_string());
        }
    }
    variables.insert("IS_ENTERPRISE_EDITION".to_string(), "false".to_string());
    variables.insert(
        "ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED".to_string(),
        is_enterprise_edition_requested(env).to_string(),
    );
    variables.remove(VAPID_PUBLIC_KEY_SETTING);
    let set = |name: &str| {
        env.get(name)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    if let (Some(key), Some(_)) = (set(VAPID_PUBLIC_KEY_SETTING), set("VAPID_PRIVATE_KEY")) {
        variables.insert(VAPID_PUBLIC_KEY_SETTING.to_string(), key.to_string());
    }
    if variables.get("BILLING_ENABLED").map(String::as_str) != Some("true") {
        variables.insert(
            "SERVER_INSTALL_KIND".to_string(),
            server_install_kind(env).to_string(),
        );
    }
    variables
}

/// `window.process.env` set to `environment_json`, in `toFrontendEnvironmentScript`'s words, as
/// `env.js` and a page's inline script set it.
pub fn frontend_environment_script(environment_json: &str) -> String {
    format!(
        "\nif(!window.process){{\n  window.process = {{}}\n}}\n\nif(!window.process.env){{\n  window.process.env = {{}}\n}}\nwindow.process.env = {environment_json};\n"
    )
}

/// Whether this server orders custom domains' certificates itself
/// (`issuesFreeCustomDomainCertificates`).
pub fn issues_free_custom_domain_certificates(env: &EnvSource) -> bool {
    env.get("LETS_ENCRYPT_ACCOUNT_KEY")
        .is_some_and(|key| !key.trim().is_empty())
        || env.get("PROVISION_SSL") == Some("true")
        || env
            .get("CUSTOM_DOMAIN_CERTIFICATES")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("letsencrypt"))
}

/// Whether the Enterprise Edition was asked for (`isEnterpriseEditionRequested`).
pub fn is_enterprise_edition_requested(env: &EnvSource) -> bool {
    env.get("IS_ENTERPRISE_EDITION") == Some("true")
        && !env
            .get("ONEUPTIME_EDITION")
            .is_some_and(|edition| edition.trim().eq_ignore_ascii_case("community"))
}

/// How the server was installed (`getServerInstallKind`).
pub fn server_install_kind(env: &EnvSource) -> &'static str {
    let set = |name: &str| env.get(name).is_some_and(|value| !value.trim().is_empty());
    let is_kubernetes = set("POD_NAME") || set("KUBERNETES_SERVICE_HOST");
    let installed_with = env
        .get("INSTALLED_WITH")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match (is_kubernetes, installed_with.as_str()) {
        (true, "docker-compose" | "docker-compose-quickstart") => "unknown",
        (true, _) => "kubernetes",
        (false, "docker-compose") => "docker-compose",
        (false, "docker-compose-quickstart") => "docker-compose-quickstart",
        (false, _) => "unknown",
    }
}

// ============================================================================
// The pages' entry script and stylesheet (FrontendEntryScript.ts,
// FrontendTailwindStylesheet.ts) and the image's layout
// ============================================================================

/// The entry script's name before builds were hashed (`UNHASHED_ENTRY_SCRIPT_FILE_NAME`).
pub const UNHASHED_ENTRY_SCRIPT_FILE_NAME: &str = "Index.js";

/// The build's manifest in `dist/`, naming the entry script (`BUILD_MANIFEST_FILE_NAME`).
pub const BUILD_MANIFEST_FILE_NAME: &str = "build.json";

/// The Tailwind runtime a page loads where its build compiled no stylesheet.
pub const TAILWIND_RUNTIME_FILE: &str = "tailwind-3.4.5.js";

/// Where the image keeps the App's files when `ONEUPTIME_FILES_ROOT` does not say (the Node
/// image's `/usr/src`).
pub const DEFAULT_IMAGE_FILES_ROOT: &str = "/usr/src";

/// Whether `name` is an entry script's (`ENTRY_SCRIPT_FILE_PATTERN`,
/// `/^Index(?:-[A-Z0-9]{8,})?\.js$/`).
pub fn is_entry_script_file_name(name: &str) -> bool {
    let Some(rest) = name
        .strip_suffix(".js")
        .and_then(|stem| stem.strip_prefix("Index"))
    else {
        return false;
    };
    rest.is_empty()
        || rest.strip_prefix('-').is_some_and(|hash| {
            hash.len() >= 8
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
}

/// The entry script a page of the app at `prefix` loads (`createFrontendEntryScriptLocator`):
/// the one its build's `dist/build.json` names, else `Index.js`.
pub fn entry_script_src(dist: Option<&Path>, prefix: &str) -> String {
    let named = dist
        .and_then(|dist| std::fs::read_to_string(dist.join(BUILD_MANIFEST_FILE_NAME)).ok())
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|manifest| manifest.get("entry")?.as_str().map(str::to_string))
        .filter(|entry| is_entry_script_file_name(entry));
    format!(
        "{prefix}/dist/{}",
        named.as_deref().unwrap_or(UNHASHED_ENTRY_SCRIPT_FILE_NAME)
    )
}

/// Whether `name` is a compiled Tailwind stylesheet's (`TAILWIND_STYLESHEET_FILE_PATTERN`,
/// `/^tailwind-[0-9A-F]{12}\.css$/`).
pub fn is_tailwind_stylesheet_file_name(name: &str) -> bool {
    name.strip_prefix("tailwind-")
        .and_then(|rest| rest.strip_suffix(".css"))
        .is_some_and(|hash| {
            hash.len() == 12
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        })
}

/// The stylesheet a page of the app at `prefix` links (`findFrontendTailwindStylesheet`): the
/// one its build compiled into `dist`; none where it compiled none, or more than one.
pub fn tailwind_stylesheet_href(dist: &Path, prefix: &str) -> Option<String> {
    let names: Vec<String> = std::fs::read_dir(dist)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_tailwind_stylesheet_file_name(name))
        .collect();
    match names.as_slice() {
        [only] => Some(format!("{prefix}/dist/{only}")),
        _ => None,
    }
}

/// Where the image keeps the App's files: `ONEUPTIME_FILES_ROOT`, else `/usr/src`.
pub fn image_files_root() -> PathBuf {
    files_root_from(std::env::var("ONEUPTIME_FILES_ROOT").ok())
}

/// The files root a `ONEUPTIME_FILES_ROOT` value names: `/usr/src` when it is
/// unset or blank.
pub fn files_root_from(value: Option<String>) -> PathBuf {
    PathBuf::from(
        value
            .filter(|root| !root.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_IMAGE_FILES_ROOT.to_string()),
    )
}

/// Each SPA's `public/` directory under `root`, where the Node image keeps it
/// (`<root>/app/FeatureSet/<folder>/public`).
pub fn image_app_public_dirs(root: &Path) -> HashMap<SpaApp, PathBuf> {
    SpaApp::ALL
        .iter()
        .map(|&app| {
            (
                app,
                root.join("app")
                    .join("FeatureSet")
                    .join(app.folder())
                    .join("public"),
            )
        })
        .collect()
}

/// `value` as JSON that a page's HTML can carry inside a `<script>` element, as
/// Common/Utils/InlineScriptJson.ts writes it: the HTML parser decides where the element ends, so
/// each `<`, `>` and `&` - and the line and paragraph separators, which older engines do not take
/// in a string literal - is its `\u` escape, the same character to JSON and to JavaScript.
pub fn inline_script_json(value: &serde_json::Value) -> String {
    let json = value.to_string();
    let mut escaped = String::with_capacity(json.len());
    for c in json.chars() {
        if matches!(c, '<' | '>' | '&' | '\u{2028}' | '\u{2029}') {
            escaped.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            escaped.push(c);
        }
    }
    escaped
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ============================================================================
// Static-Allowlist Install Script Host (`/install/:name[/:file]`)
// ============================================================================

/// Route prefix where install scripts are served.
pub const INSTALL_SCRIPTS_ROUTE: &str = "/install";
/// Default script filename inside agent folders.
pub const INSTALL_SCRIPT_FILE: &str = "install.sh";
/// Default troubleshoot script filename.
pub const TROUBLESHOOT_SCRIPT_FILE: &str = "troubleshoot.sh";
/// Helm diagnostic script filename stamped with `SCRIPT_RELEASE`.
pub const DIAGNOSE_SCRIPT_FILE: &str = "diagnose.sh";
/// 404 headline printed for unknown install script requests (deliberately brand-neutral).
pub const INSTALL_NOT_FOUND_HEADLINE: &str = "Not found. These install scripts are served here:";

/// One statically allowlisted install script entry (exact parity with `InstallScripts.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallScriptEntry {
    /// Entry URL segment (`/install/<name>`).
    pub name: &'static str,
    /// Human-readable title (brand-neutral).
    pub title: &'static str,
    /// Source directory relative to repository/image root.
    pub source_directory: &'static str,
    /// Primary script served at `/install/<name>`, or `None` if files-only.
    pub script: Option<&'static str>,
    /// Exact allowlisted relative filenames served at `/install/<name>/<file>`.
    pub files: &'static [&'static str],
}

/// All 17 statically allowlisted install script entries.
pub const INSTALL_SCRIPTS: &[InstallScriptEntry] = &[
    InstallScriptEntry {
        name: "air-gapped",
        title: "Air-gapped image bundle",
        source_directory: "HelmChart/AirGap",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "ceph-agent",
        title: "Ceph agent",
        source_directory: "agents/CephAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-ceph-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "cli",
        title: "CLI",
        source_directory: "Install/CLI",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "database-agent",
        title: "Database agent",
        source_directory: "agents/DatabaseAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "configs/elasticsearch.yaml",
            "configs/memcached.yaml",
            "configs/mongodb.yaml",
            "configs/mysql.yaml",
            "configs/oracledb.yaml",
            "configs/postgresql.yaml",
            "configs/redis.yaml",
            "configs/sqlserver.yaml",
            "systemd/oneuptime-database-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "diagnose",
        title: "Helm install diagnostics",
        source_directory: "HelmChart/Public",
        script: Some(DIAGNOSE_SCRIPT_FILE),
        files: &[DIAGNOSE_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "docker-agent",
        title: "Docker agent",
        source_directory: "agents/DockerAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "systemd/oneuptime-docker-agent.service",
        ],
    },
    InstallScriptEntry {
        name: "docker-swarm-agent",
        title: "Docker Swarm agent",
        source_directory: "agents/DockerSwarmAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "inventory-snapshot.sh",
            "systemd/oneuptime-docker-swarm-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "host-ai-agent",
        title: "Host AI agent",
        source_directory: "agents/HostAIAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "systemd/oneuptime-host-ai-agent.service",
        ],
    },
    InstallScriptEntry {
        name: "kubernetes-agent",
        title: "Kubernetes agent",
        source_directory: "HelmChart/Public/kubernetes-agent",
        script: None,
        files: &[TROUBLESHOOT_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "openstack-agent",
        title: "OpenStack agent",
        source_directory: "agents/OpenStackAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-openstack-agent.service",
            "systemd/oneuptime-openstack-agent-native.service",
            "systemd/oneuptime-openstack-exporter-native.service",
            "systemd/oneuptime-openstack-quota-exporter-native.service",
            "access/application-credential-access-rules.json",
            "access/access-rules-for-cloud.py",
            "access/policy/keystone.yaml",
            "access/policy/neutron.yaml",
            "access/policy/nova.yaml",
            "access/policy/placement.yaml",
            "access/write-application-credential-access-rules.json",
            "access/policy/write-nova.yaml",
            "control-plane-targets.py",
            "install-logs.sh",
            "docker-compose.logs.yml",
            "otel-collector-logs-files.yaml",
            "otel-collector-logs-journald.yaml",
            "systemd/oneuptime-openstack-logs-native.service",
            "install-traces.sh",
            "docker-compose.traces.yml",
            "otel-collector-traces.yaml",
            "systemd/oneuptime-openstack-traces-native.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "podman-agent",
        title: "Podman agent",
        source_directory: "agents/PodmanAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "systemd/oneuptime-podman-agent.service",
        ],
    },
    InstallScriptEntry {
        name: "probe",
        title: "Custom probe",
        source_directory: "Install/Probe",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "proxmox-agent",
        title: "Proxmox agent",
        source_directory: "agents/ProxmoxAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-proxmox-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "runner",
        title: "Self-hosted runner",
        source_directory: "Install/Runner",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "storage-array-agent",
        title: "Storage Array agent",
        source_directory: "agents/StorageArrayAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "otel-collector-config.flasharray-exporter.yaml",
            "otel-collector-config.flashblade.yaml",
            "otel-collector-config.powerstore.yaml",
            "powerstore-exporter.Dockerfile",
            "powerstore-syslog.yaml",
            "otel-collector-config.netapp-ontap.yaml",
            "netapp-harvest.yml",
            "netapp-harvest-rest.yaml",
            "netapp-harvest-keyperf.yaml",
            "netapp-harvest-restperf.yaml",
            "otel-collector-config.powerscale.yaml",
            "systemd/oneuptime-storage-array-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "vmware-agent",
        title: "VMware agent",
        source_directory: "agents/VMwareAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-vmware-agent.service",
            "systemd/oneuptime-vmware-agent-native.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "xcp-ng-agent",
        title: "XCP-ng agent",
        source_directory: "agents/XcpNgAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-xcp-ng-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
];

/// Looks up an install script entry by exact `name`.
pub fn get_install_script_entry(name: &str) -> Option<&'static InstallScriptEntry> {
    INSTALL_SCRIPTS.iter().find(|e| e.name == name)
}

/// Looks up a listed file of `entry` by exact string equality (never path-normalized).
pub fn get_install_script_file(
    entry: &'static InstallScriptEntry,
    file: &str,
) -> Option<&'static str> {
    entry.files.iter().copied().find(|&f| f == file)
}

/// Normalizes `version` for `X-OneUptime-Version` (omits empty or `"unknown"`).
pub fn served_version(version: &str) -> Option<&str> {
    let trimmed = version.trim();
    if trimmed.is_empty() || trimmed == "unknown" {
        None
    } else {
        Some(trimmed)
    }
}

/// `/^[0-9A-Za-z][0-9A-Za-z._+-]*$/`: a plain version token, safe inside bash double quotes.
fn is_safe_release_version(version: &str) -> bool {
    version
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// The line `diagnose.sh` leaves for its release.
const DIAGNOSE_RELEASE_LINE: &str = "SCRIPT_RELEASE=\"\"";

/// Stamps `SCRIPT_RELEASE="<version>"` into `diagnose.sh`, as stampDiagnoseScript does: in place
/// of the first `/^SCRIPT_RELEASE=""$/m` of the file read as UTF-8 - a line ends at "\n", "\r",
/// U+2028 or U+2029, as JavaScript's multiline `^` and `$` take it - when `version` is a plain
/// version token. The file as it is otherwise.
pub fn stamp_diagnose_script(content: &[u8], version: &str) -> Bytes {
    let Some(served) = served_version(version).filter(|v| is_safe_release_version(v)) else {
        return Bytes::copy_from_slice(content);
    };
    let text = String::from_utf8_lossy(content);
    let is_line_end = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let release_line = text
        .match_indices(DIAGNOSE_RELEASE_LINE)
        .map(|(at, line)| (at, at + line.len()))
        .find(|&(at, end)| {
            text[..at].chars().next_back().is_none_or(is_line_end)
                && text[end..].chars().next().is_none_or(is_line_end)
        });
    match release_line {
        Some((at, end)) => Bytes::from(format!(
            "{}SCRIPT_RELEASE=\"{served}\"{}",
            &text[..at],
            &text[end..]
        )),
        None => Bytes::copy_from_slice(content),
    }
}

/// Builds the brand-neutral 404 listing of served install scripts.
pub fn install_not_found_text() -> String {
    let scripts: Vec<&InstallScriptEntry> = INSTALL_SCRIPTS
        .iter()
        .filter(|e| e.script.is_some())
        .collect();
    let width = scripts
        .iter()
        .map(|e| INSTALL_SCRIPTS_ROUTE.len() + 1 + e.name.len())
        .max()
        .unwrap_or(0);
    let mut lines = vec![INSTALL_NOT_FOUND_HEADLINE.to_string(), String::new()];
    for entry in scripts {
        let addr = format!("{INSTALL_SCRIPTS_ROUTE}/{}", entry.name);
        lines.push(format!("  {addr:<width$}   {}", entry.title));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Preloaded in-memory `/install` script host.
#[derive(Debug, Clone)]
pub struct InstallScriptHost {
    version: String,
    files: Arc<HashMap<String, Option<Bytes>>>,
}

impl InstallScriptHost {
    /// Preloads every allowlisted install script from `root` once at startup,
    /// stamping `SCRIPT_RELEASE` into `diagnose.sh`.
    pub fn load_from_root(root: &Path, version: impl Into<String>) -> Self {
        let version = version.into();
        let mut files = HashMap::new();
        for entry in INSTALL_SCRIPTS {
            for &file in entry.files {
                let full_path = root.join(entry.source_directory).join(file);
                let key = format!("{}/{file}", entry.name);
                let data = std::fs::read(&full_path).ok().map(|raw| {
                    if entry.name == "diagnose" && file == DIAGNOSE_SCRIPT_FILE {
                        stamp_diagnose_script(&raw, &version)
                    } else {
                        Bytes::from(raw)
                    }
                });
                files.insert(key, data);
            }
        }
        Self {
            version,
            files: Arc::new(files),
        }
    }

    /// Creates an in-memory `InstallScriptHost` from explicit `(key, content)` pairs
    /// (key format: `"<name>/<file>"`). Stamps `diagnose.sh` automatically.
    pub fn from_in_memory(version: impl Into<String>, entries: HashMap<String, Bytes>) -> Self {
        let version = version.into();
        let mut files = HashMap::new();
        for entry in INSTALL_SCRIPTS {
            for &file in entry.files {
                let key = format!("{}/{file}", entry.name);
                let data = entries.get(&key).map(|raw| {
                    if entry.name == "diagnose" && file == DIAGNOSE_SCRIPT_FILE {
                        stamp_diagnose_script(raw, &version)
                    } else {
                        raw.clone()
                    }
                });
                files.insert(key, data);
            }
        }
        Self {
            version,
            files: Arc::new(files),
        }
    }

    fn common_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        // A version that cannot be a header value (a control character in it) goes without the
        // header: Node's setHeader would throw, and every install address answer 500.
        if let Some(ver) = served_version(&self.version) {
            if let Ok(val) = HeaderValue::from_str(ver) {
                headers.insert(HeaderName::from_static("x-oneuptime-version"), val);
            }
        }
        headers
    }

    fn not_found_response(&self) -> Response {
        (
            StatusCode::NOT_FOUND,
            self.common_headers(),
            install_not_found_text(),
        )
            .into_response()
    }

    fn send_file(&self, entry: &'static InstallScriptEntry, file: &'static str) -> Response {
        let key = format!("{}/{file}", entry.name);
        let mut headers = self.common_headers();
        let Some(Some(content)) = self.files.get(&key) else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                headers,
                format!(
                    "This OneUptime cannot read {INSTALL_SCRIPTS_ROUTE}/{}/{file}. Its logs say why.\n",
                    entry.name
                ),
            )
                .into_response();
        };
        let basename = file.rsplit('/').next().unwrap_or(file);
        // Every listed file's name can be a header value; one that could not would go without it.
        headers.extend(
            HeaderValue::from_str(&format!("inline; filename=\"{basename}\""))
                .ok()
                .map(|disposition| (header::CONTENT_DISPOSITION, disposition)),
        );
        (StatusCode::OK, headers, Body::from(content.clone())).into_response()
    }

    /// Builds an Axum router mounted at `/install`.
    pub fn into_router(self) -> Router {
        let state = Arc::new(self);
        Router::new()
            .route("/install", get(install_root_not_found))
            .route("/install/{name}", get(install_script_handler))
            .route("/install/{name}/{*file}", get(install_file_handler))
            .with_state(state)
    }
}

async fn install_root_not_found(State(host): State<Arc<InstallScriptHost>>) -> Response {
    host.not_found_response()
}

async fn install_script_handler(
    State(host): State<Arc<InstallScriptHost>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let Some(entry) = get_install_script_entry(&name) else {
        return host.not_found_response();
    };
    let Some(script) = entry.script else {
        return host.not_found_response();
    };
    host.send_file(entry, script)
}

async fn install_file_handler(
    State(host): State<Arc<InstallScriptHost>>,
    AxumPath((name, file)): AxumPath<(String, String)>,
) -> Response {
    let Some(entry) = get_install_script_entry(&name) else {
        return host.not_found_response();
    };
    let Some(listed) = get_install_script_file(entry, &file) else {
        return host.not_found_response();
    };
    host.send_file(entry, listed)
}
