//! Product branding providers and custom-domain / status-page / public-dashboard resolution.

use crate::feeds::{StatusPageMaintenanceFeedData, StatusPageRssFeedData};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, StatusCode};
use ou_config::js;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::IpAddr;

// ============================================================================
// Neutral ProductBranding Hook & Branded Manifest (parity with BrandedManifest.ts)
// ============================================================================

/// Default upstream product name.
pub const DEFAULT_PRODUCT_NAME: &str = "OneUptime";

/// The longest product name, counted as JavaScript counts it (`PRODUCT_NAME_MAX_LENGTH`):
/// it sits in page titles, headers and email subjects.
const PRODUCT_NAME_MAX_LENGTH: usize = 50;

/// Neutral product branding metadata supplied by an enterprise or installation hook.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductBranding {
    /// Custom installation product name (`"OneUptime"` when unrenamed).
    pub product_name: Option<String>,
    /// Where a "Powered by <name>" line links to. Without it, the line has no link.
    #[serde(default)]
    pub website_url: Option<String>,
    /// Optional custom browser favicon URL.
    pub favicon_url: Option<String>,
    /// Optional custom light-theme logo URL.
    pub logo_url: Option<String>,
    /// Optional custom dark-theme logo URL.
    pub dark_logo_url: Option<String>,
    /// Whether the light-theme logo can go in an email: a PNG, JPEG or GIF. Many mail
    /// clients draw neither SVG nor WebP.
    #[serde(default)]
    pub is_logo_email_safe: bool,
}

impl ProductBranding {
    /// Only what a branding may show, each part only when it is usable, as
    /// `ProductBrandingUtil.sanitize` keeps it: a name of at most 50 characters without line
    /// breaks or `< > { }`, an http(s) website, and images that are paths on this host. The
    /// rest is left out rather than shown.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let image = |url: &Option<String>| url.clone().filter(|url| is_same_host_path(url));
        let logo_url = image(&self.logo_url);
        Self {
            product_name: trimmed_if(self.product_name.as_deref(), is_usable_product_name),
            website_url: trimmed_if(self.website_url.as_deref(), is_website_url),
            favicon_url: image(&self.favicon_url),
            is_logo_email_safe: self.is_logo_email_safe && logo_url.is_some(),
            logo_url,
            dark_logo_url: image(&self.dark_logo_url),
        }
    }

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

/// `value` as JavaScript trims it, when `is_usable` says so of what is left.
fn trimmed_if(value: Option<&str>, is_usable: impl Fn(&str) -> bool) -> Option<String> {
    value
        .map(js::trim)
        .filter(|value| is_usable(value))
        .map(str::to_string)
}

/// Whether a product may go by `name` (`ProductBrandingUtil.getProductNameProblem`).
fn is_usable_product_name(name: &str) -> bool {
    !name.is_empty()
        && js::utf16_len(name) <= PRODUCT_NAME_MAX_LENGTH
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '{' | '}'))
}

/// Whether `url` is a whole http(s) address (`ProductBrandingUtil.isWebsiteUrl`).
fn is_website_url(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !rest.is_empty()
            && !rest.starts_with(['/', '?', '#'])
            && !rest.contains(js::is_whitespace)
    })
}

/// Whether `url` is a path on this host, `/x`: never `//host`, which is another host, nor an
/// address with a scheme (`ProductBrandingUtil.isSameHostPath`).
fn is_same_host_path(url: &str) -> bool {
    url.starts_with('/')
        && !url.starts_with("//")
        && !url.contains('\\')
        && !url.contains(js::is_whitespace)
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
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Clone)]
pub struct StaticProductBrandingProvider(pub Option<ProductBranding>);

#[cfg(any(test, feature = "testing"))]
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
