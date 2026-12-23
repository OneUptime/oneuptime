//! The React frontends, served as Node's Frontend feature set serves them
//! (`packages/App/FeatureSet/Frontend/Index.ts`): under each frontend's
//! prefix its built files, its `env.js`, a 404 for a build file that is not
//! there, and its page for every other address; at the root the
//! Dashboard's PWA files and, for the primary host of a server without
//! billing, the Dashboard's page; and on any other host, the page of the
//! public dashboard, form or status page whose own host it is
//! ([`public_pages`]).
//!
//! Each page is the frontend's `views/index.ejs`, rendered when the image
//! is built (`rust/crates/ou-app/frontend/render-pages.js`) with the
//! branding, stylesheet and entry script Node fills in, and a marker where
//! Node writes what each request names - the environment, and a status
//! page's or public dashboard's own title, theme and the rest: each request
//! writes them in ([`page`]), as Node's `renderFrontendIndexPage` does.

pub mod admin;
pub mod env;
pub mod files;
pub mod page;
pub mod public_pages;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, EXPIRES, HOST, LOCATION, PRAGMA};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use ou_frontend_host::ingress::{is_primary_host, EdgeRateLimiter};
use ou_frontend_host::public_pages::read_frontend_tailwind_classes;
use ou_frontend_host::spa::{
    apply_product_branding_to_manifest, is_frontend_static_file_path,
    should_skip_dashboard_fallback_route, tailwind_stylesheet_href, DefaultProductBrandingProvider,
    FrontendDomainResolver, ProductBranding, ProductBrandingProvider, SpaHostConfig, SpaHostState,
    DEFAULT_PRODUCT_NAME,
};
use ou_security::{ClientIpResolver, OnCallCalendarFeedRateLimit};
use sqlx::PgPool;

use self::admin::AdminPageAccess;
use self::env::FrontendEnvironment;
use self::page::{
    write_escaped, Page, PageVariant, Slot, DEFAULT_PRODUCT_DESCRIPTION,
    FORM_DOMAIN_FAVICON_PAGE_FILE, FORM_DOMAIN_PAGE_FILE,
};
use ou_frontend_host::spa::FRONTEND_ENVIRONMENT_CACHE_CONTROL;

/// Where a rendered page has Node's environment script written into it.
pub const ENVIRONMENT_PLACEHOLDER: &str = "/*__ONEUPTIME_FRONTEND_ENVIRONMENT__*/";

/// The Dashboard's files Node serves at the root (`DashboardRootPwaFileMap`).
pub const ROOT_PWA_FILES: &[(&str, &str)] = &[
    ("/manifest.json", "manifest.json"),
    ("/sw.js", "sw.js"),
    ("/service-worker.js", "sw.js"),
    ("/browserconfig.xml", "browserconfig.xml"),
];

/// Where the sign-in pages send a server's first visitor (Node's `REGISTER_PAGE_PATH`).
pub const REGISTER_PAGE_PATH: &str = "/accounts/register";

/// `X-Robots-Tag` for a page search engines must not keep.
pub const NOINDEX_ROBOTS_DIRECTIVE: &str = "noindex, nofollow";

/// One of the React frontends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frontend {
    /// Sign in, sign up, and the rest of an account's pages (`/accounts`).
    Accounts,
    /// The Dashboard (`/dashboard`).
    Dashboard,
    /// The Admin Dashboard (`/admin`).
    AdminDashboard,
    /// Status pages (`/status-page`).
    StatusPage,
    /// Public dashboards (`/public-dashboard`).
    PublicDashboard,
}

impl Frontend {
    /// Every frontend, in the order Node registers them.
    pub const ALL: [Self; 5] = [
        Self::Accounts,
        Self::Dashboard,
        Self::AdminDashboard,
        Self::StatusPage,
        Self::PublicDashboard,
    ];

    /// The address prefix it is served under.
    pub fn route_prefix(self) -> &'static str {
        match self {
            Self::Accounts => "/accounts",
            Self::Dashboard => "/dashboard",
            Self::AdminDashboard => "/admin",
            Self::StatusPage => "/status-page",
            Self::PublicDashboard => "/public-dashboard",
        }
    }

    /// Its folder under `packages/App/FeatureSet`.
    pub fn folder(self) -> &'static str {
        match self {
            Self::Accounts => "Accounts",
            Self::Dashboard => "Dashboard",
            Self::AdminDashboard => "AdminDashboard",
            Self::StatusPage => "StatusPage",
            Self::PublicDashboard => "PublicDashboard",
        }
    }

    /// Whether only the installation's own host is served its pages.
    fn primary_host_only(self) -> bool {
        matches!(
            self,
            Self::Accounts | Self::Dashboard | Self::AdminDashboard
        )
    }

    /// Whether every host is served its files (a custom domain's form loads
    /// the Accounts bundle).
    fn static_files_on_every_host(self) -> bool {
        self == Self::Accounts
    }

    /// Whether this frontend's `env.js` and inline environment carry
    /// Enterprise Help & Support settings (`shouldCarryHelpAndSupport`).
    fn carries_help_and_support(self) -> bool {
        matches!(self, Self::Dashboard | Self::Accounts)
    }
}

/// A frontend's files and pages.
#[derive(Debug, Clone)]
struct Site {
    frontend: Frontend,
    public: PathBuf,
    /// Its pages, by variant.
    pages: HashMap<PageVariant, Page>,
    /// Branded (renamed, default favicons) pages by variant (`*.branded.html`).
    branded_pages: HashMap<PageVariant, Page>,
    /// Branded (custom favicon) pages by variant (`*.favicon.html`).
    favicon_pages: HashMap<PageVariant, Page>,
    /// StatusPage pages rendered with Tailwind's browser runtime (`*.tailwind.html`).
    tailwind_pages: HashMap<PageVariant, Page>,
    /// Whether this frontend's `public/dist` contains a compiled Tailwind stylesheet.
    has_tailwind_stylesheet: bool,
    /// Classes extracted from the compiled Tailwind stylesheet (`read_frontend_tailwind_classes`).
    tailwind_classes: Option<HashSet<String>>,
    /// The Accounts frontend's page for a form on its own domain.
    form_page: Option<Page>,
    /// The Accounts frontend's form-domain page rendered with a custom favicon slot.
    form_favicon_page: Option<Page>,
}

impl Site {
    fn read(frontend: Frontend, folder: &Path) -> Self {
        let views = folder.join("views");
        let public = folder.join("public");
        let pages = PageVariant::ALL
            .iter()
            .filter_map(|&variant| {
                Page::read(&views.join(variant.file())).map(|page| (variant, page))
            })
            .collect();
        let branded_pages = PageVariant::ALL
            .iter()
            .filter_map(|&variant| {
                Page::read(&views.join(variant.branded_file())).map(|page| (variant, page))
            })
            .collect();
        let favicon_pages = PageVariant::ALL
            .iter()
            .filter_map(|&variant| {
                Page::read(&views.join(variant.favicon_file())).map(|page| (variant, page))
            })
            .collect();
        let (tailwind_pages, has_tailwind_stylesheet, tailwind_classes) =
            if frontend == Frontend::StatusPage {
                let tailwind_pages = PageVariant::ALL
                    .iter()
                    .filter_map(|&variant| {
                        Page::read(&views.join(variant.tailwind_file())).map(|page| (variant, page))
                    })
                    .collect();
                let dist = public.join("dist");
                let has_sheet = tailwind_stylesheet_href(&dist, frontend.route_prefix()).is_some();
                let classes = if has_sheet {
                    read_frontend_tailwind_classes(&dist)
                } else {
                    None
                };
                (tailwind_pages, has_sheet, classes)
            } else {
                (HashMap::new(), false, None)
            };
        let form_page = match frontend {
            Frontend::Accounts => Page::read(&views.join(FORM_DOMAIN_PAGE_FILE)),
            _ => None,
        };
        let form_favicon_page = match frontend {
            Frontend::Accounts => Page::read(&views.join(FORM_DOMAIN_FAVICON_PAGE_FILE)),
            _ => None,
        };
        Self {
            frontend,
            public,
            pages,
            branded_pages,
            favicon_pages,
            tailwind_pages,
            has_tailwind_stylesheet,
            tailwind_classes,
            form_page,
            form_favicon_page,
        }
    }

    /// The page to send: `wanted`, or the nearest the image has
    /// ([`PageVariant::fallbacks`]).
    fn page(&self, wanted: PageVariant) -> Option<&Page> {
        wanted
            .fallbacks()
            .find_map(|variant| self.pages.get(&variant))
    }

    /// The page to send for live `branding`: prefers the custom-favicon variant when a custom
    /// favicon is configured, then the renamed variant when renamed, falling back to `self.page`.
    fn page_for_branding(
        &self,
        wanted: PageVariant,
        branding: Option<&ProductBranding>,
    ) -> Option<&Page> {
        let has_favicon = branding
            .and_then(|b| b.favicon_url.as_deref())
            .is_some_and(|u| !u.trim().is_empty());
        if has_favicon {
            if let Some(page) = wanted
                .fallbacks()
                .find_map(|variant| self.favicon_pages.get(&variant))
            {
                return Some(page);
            }
        }
        if branding.is_some_and(ProductBranding::is_renamed) {
            if let Some(page) = wanted
                .fallbacks()
                .find_map(|variant| self.branded_pages.get(&variant))
            {
                return Some(page);
            }
        }
        self.page(wanted)
    }

    /// The form-domain page for live `branding`.
    fn form_page_for_branding(&self, branding: Option<&ProductBranding>) -> Option<&Page> {
        let has_favicon = branding
            .and_then(|b| b.favicon_url.as_deref())
            .is_some_and(|u| !u.trim().is_empty());
        if has_favicon {
            if let Some(page) = self.form_favicon_page.as_ref() {
                return Some(page);
            }
        }
        self.form_page.as_ref()
    }

    /// The Tailwind-runtime page to send for a status page whose custom code
    /// references classes missing from the compiled stylesheet.
    fn tailwind_page(&self, wanted: PageVariant) -> Option<&Page> {
        wanted
            .fallbacks()
            .find_map(|variant| self.tailwind_pages.get(&variant))
    }
}

/// What the frontends are served with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendSettings {
    /// `packages/App` in the image.
    pub app_root: PathBuf,
    /// The installation's host (`HOST`): with `localhost` and `ingress`, the
    /// primary hosts.
    pub host: String,
    /// `BILLING_ENABLED`: the hosted service, where the root is the website's.
    pub billing_enabled: bool,
    /// Whether pages load Google Tag Manager (Node's `GoogleTagManagerEnabled`).
    pub tag_manager: bool,
}

/// Whether a server without accounts is waiting for its first (Node's
/// `isWaitingForFirstAccount`): once it has had one, it is never asked again.
#[derive(Debug)]
pub struct FirstAccount {
    postgres: PgPool,
    billing_enabled: bool,
    has_had_an_account: AtomicBool,
}

/// Neither an account nor a project yet (Node's `UserService.isAwaitingFirstAccount`).
const AWAITING_FIRST_ACCOUNT: &str = r#"SELECT NOT EXISTS (SELECT 1 FROM "User" WHERE "deletedAt" IS NULL) AND NOT EXISTS (SELECT 1 FROM "Project" WHERE "deletedAt" IS NULL)"#;

impl FirstAccount {
    /// Asks `postgres`; a server with billing never waits.
    pub fn new(postgres: PgPool, billing_enabled: bool) -> Self {
        Self {
            postgres,
            billing_enabled,
            has_had_an_account: AtomicBool::new(false),
        }
    }

    /// Whether the server has no account and no project yet. When that
    /// cannot be told, the usual sign-in page is shown.
    pub async fn is_waiting(&self) -> bool {
        if self.billing_enabled || self.has_had_an_account.load(Ordering::Relaxed) {
            return false;
        }
        match sqlx::query_scalar::<_, bool>(AWAITING_FIRST_ACCOUNT)
            .fetch_one(&self.postgres)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                self.has_had_an_account.store(true, Ordering::Relaxed);
                false
            }
            Err(error) => {
                tracing::warn!(%error, "Could not tell whether this server has an account yet; showing the usual sign-in page.");
                false
            }
        }
    }
}

/// Where status pages', public dashboards' and forms' own pages are read
/// from.
#[derive(Debug, Clone)]
pub struct PublicPages {
    /// The pages' data, and which page a host of its own is (Node's
    /// `getStatusPageData`, `getPublicDashboardData`,
    /// `CustomDomainResolutionCache` and `FormService`).
    pub resolver: Arc<dyn FrontendDomainResolver>,
    /// The visitor's address, as Node's `resolveClientIp` reads it: a form
    /// is shown only to the addresses it lets in.
    pub client_ip: ClientIpResolver,
}

/// The frontends' files and pages, on every host Node serves them on.
#[derive(Debug)]
pub struct FrontendHost {
    /// Every frontend but the Dashboard.
    sites: Vec<Site>,
    /// The Dashboard, which also answers what no other route takes.
    dashboard: Site,
    dashboard_public: PathBuf,
    settings: FrontendSettings,
    environment: FrontendEnvironment,
    first_account: FirstAccount,
    admin: AdminPageAccess,
    public_pages: PublicPages,
    /// Status page RSS, maintenance calendar (`.ics`), and `llms.txt` feed host.
    feeds: SpaHostState,
}

impl FrontendHost {
    /// The frontends under `settings.app_root`, their pages read once; the
    /// Admin Dashboard's refused to whom `admin` refuses it; status pages',
    /// public dashboards' and forms' own pages and feeds read from `public_pages`.
    pub fn new(
        settings: FrontendSettings,
        environment: FrontendEnvironment,
        first_account: FirstAccount,
        admin: AdminPageAccess,
        public_pages: PublicPages,
    ) -> Self {
        let feature_sets = settings.app_root.join("FeatureSet");
        let read = |frontend: Frontend| Site::read(frontend, &feature_sets.join(frontend.folder()));
        let sites = Frontend::ALL
            .iter()
            .filter(|&&frontend| frontend != Frontend::Dashboard)
            .map(|&frontend| read(frontend))
            .collect();
        let feeds = SpaHostState {
            config: Arc::new(SpaHostConfig {
                primary_host: settings.host.clone(),
                http_protocol: "http".to_string(),
                billing_enabled: settings.billing_enabled,
                ..SpaHostConfig::default()
            }),
            branding: Arc::new(DefaultProductBrandingProvider),
            resolver: Arc::clone(&public_pages.resolver),
            rss_limiter: Arc::new(EdgeRateLimiter::default()),
            calendar_limits: ou_frontend_host::in_process_calendar_limits(),
        };
        Self {
            sites,
            dashboard: read(Frontend::Dashboard),
            dashboard_public: feature_sets.join("Dashboard").join("public"),
            settings,
            environment,
            first_account,
            admin,
            public_pages,
            feeds,
        }
    }

    /// Sets the configured public HTTP protocol (`"http"` or `"https"`) used
    /// when generating absolute feed URLs (`/rss`, `/maintenance.ics`, `/llms.txt`).
    pub fn with_http_protocol(mut self, protocol: impl Into<String>) -> Self {
        let mut cfg = (*self.feeds.config).clone();
        cfg.http_protocol = protocol.into();
        self.feeds.config = Arc::new(cfg);
        self
    }

    /// Counts the maintenance calendars' requests by `limits`: where every replica counts them.
    pub fn with_calendar_limits(mut self, limits: OnCallCalendarFeedRateLimit) -> Self {
        self.feeds.calendar_limits = limits;
        self
    }

    /// Sets the product branding provider used by maintenance calendar and
    /// `llms.txt` feed responses (e.g. Enterprise white-label branding).
    pub fn with_branding(mut self, branding: Arc<dyn ProductBrandingProvider>) -> Self {
        self.feeds.branding = branding;
        self
    }

    /// The frontends whose pages were not found (an image built without them).
    pub fn missing_pages(&self) -> Vec<Frontend> {
        self.every_site()
            .filter(|site| site.page(PageVariant::default()).is_none())
            .map(|site| site.frontend)
            .collect()
    }

    /// The answer to a request from `peer` (the connection's address, where
    /// the server keeps it), or `None` when no frontend takes it (Node's
    /// `next()`).
    pub async fn answer(
        &self,
        method: &Method,
        uri: &Uri,
        request: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> Option<Response> {
        if method != Method::GET && method != Method::HEAD {
            return None;
        }
        let path = uri.path();
        if public_pages::is_feed_path(path) {
            let client_ip = self
                .public_pages
                .client_ip
                .resolve(request, peer)
                .and_then(|raw| raw.parse::<IpAddr>().ok())
                .or(peer)
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
            return self
                .feeds
                .handle_feed_request(method, request, uri, client_ip)
                .await;
        }
        let host = request.get(HOST).and_then(|value| value.to_str().ok());
        let primary = is_primary_host(host, &self.settings.host);
        if primary
            && (path == "/dashboard/manifest.json"
                || (!self.settings.billing_enabled && path == "/manifest.json"))
        {
            if let Some(response) = self.branded_manifest_response(method).await {
                return Some(response);
            }
        }
        for site in self.every_site() {
            let prefix = site.frontend.route_prefix();
            let Some(rest) = path.strip_prefix(prefix) else {
                continue;
            };
            if !rest.is_empty() && !rest.starts_with('/') {
                continue;
            }
            if let Some(response) = self.answer_for(site, rest, uri, request, primary).await {
                return Some(response);
            }
        }
        if !primary {
            return self.custom_domain_page(uri, request, peer).await;
        }
        if self.settings.billing_enabled {
            return None;
        }
        if let Some((_, file)) = ROOT_PWA_FILES.iter().find(|(route, _)| *route == path) {
            return files::serve(&self.dashboard_public, file, request, |_| {
                files::SEND_FILE_CACHE_CONTROL
            })
            .await;
        }
        if should_skip_dashboard_fallback_route(path) {
            return None;
        }
        self.page(&self.dashboard, uri, request).await
    }

    /// Every frontend's site, the Dashboard's last.
    fn every_site(&self) -> impl Iterator<Item = &Site> {
        self.sites.iter().chain(std::iter::once(&self.dashboard))
    }

    /// `frontend`'s site.
    fn site(&self, frontend: Frontend) -> Option<&Site> {
        self.every_site().find(|site| site.frontend == frontend)
    }

    async fn answer_for(
        &self,
        site: &Site,
        rest: &str,
        uri: &Uri,
        request: &HeaderMap,
        primary: bool,
    ) -> Option<Response> {
        let frontend = site.frontend;
        if !frontend.primary_host_only() || frontend.static_files_on_every_host() || primary {
            if let Some(response) =
                files::serve(&site.public, rest, request, files::frontend_cache_control).await
            {
                return Some(response);
            }
            if rest == "/env.js" {
                return Some(self.env_js(frontend.carries_help_and_support()).await);
            }
            if is_frontend_static_file_path(frontend.route_prefix(), uri.path()) {
                return Some(static_file_not_found());
            }
        }
        if frontend.primary_host_only() && !primary {
            return None;
        }
        self.page(site, uri, request).await
    }

    /// `env.js` (Node's `sendFrontendEnvironmentResponse`).
    async fn env_js(&self, include_help_and_support: bool) -> Response {
        let mut response = Response::new(Body::from(
            self.environment.script_for(include_help_and_support).await,
        ));
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("text/javascript"));
        set_environment_cache_headers(response.headers_mut());
        response
    }

    /// Branded Dashboard web app manifest (`registerBrandedDashboardManifest` in Node):
    /// returns `Some(response)` with `Cache-Control: no-cache` when active Enterprise
    /// `ProductBranding` customizes the manifest, or `None` to fall through to static `files::serve`.
    async fn branded_manifest_response(&self, method: &Method) -> Option<Response> {
        let branding = self.feeds.branding.current_branding().await?;
        if !branding.is_customized() {
            return None;
        }
        let manifest_path = self.dashboard_public.join("manifest.json");
        let raw = match tokio::fs::read_to_string(&manifest_path).await {
            Ok(raw) => raw,
            Err(error) => {
                tracing::error!(
                    path = %manifest_path.display(),
                    %error,
                    "Failed to read Dashboard manifest.json for product branding"
                );
                return None;
            }
        };
        let manifest: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(parsed) => parsed,
            Err(error) => {
                tracing::error!(
                    path = %manifest_path.display(),
                    %error,
                    "Failed to parse Dashboard manifest.json for product branding"
                );
                return None;
            }
        };
        let branded = apply_product_branding_to_manifest(&manifest, Some(&branding))?;
        let body = branded.to_string();
        let mut response = Response::new(if method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(body)
        });
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/manifest+json; charset=utf-8"),
        );
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        Some(response)
    }

    /// A frontend's page (Node's `renderFrontendIndexPage`).
    async fn page(&self, site: &Site, uri: &Uri, request: &HeaderMap) -> Option<Response> {
        match site.frontend {
            Frontend::Accounts
                if is_sign_in_page_path(uri.path()) && self.first_account.is_waiting().await =>
            {
                return Some(register_first_account(uri));
            }
            Frontend::AdminDashboard => {
                if let Some(refusal) = self.admin.refusal(request).await {
                    return Some(refusal);
                }
            }
            Frontend::StatusPage => return self.status_page(site, uri, request).await,
            Frontend::PublicDashboard => return self.public_dashboard(site, uri, request).await,
            _ => {}
        }
        let branding = self.feeds.branding.current_branding().await;
        let variant = PageVariant::new(self.settings.tag_manager, false, false);
        let page = site.page_for_branding(variant, branding.as_ref())?;
        Some(
            self.render_with_env_and_branding(
                site.frontend.carries_help_and_support(),
                page,
                branding.as_ref(),
                |_, _| {},
            )
            .await,
        )
    }

    /// `page` with the request's environment, and what `write` writes for
    /// each of its other slots (Node's `res.render`): HTML, sent under
    /// env.js's cache policy where it carries the environment.
    async fn render(&self, page: &Page, write: impl FnMut(Slot, &mut String)) -> Response {
        self.render_with_env_and_branding(false, page, None, write)
            .await
    }

    async fn render_with_env_and_branding(
        &self,
        include_help_and_support: bool,
        page: &Page,
        branding: Option<&ProductBranding>,
        mut write: impl FnMut(Slot, &mut String),
    ) -> Response {
        let environment = self
            .environment
            .inline_script_for(include_help_and_support)
            .await;
        let product_name = branding
            .map(ProductBranding::effective_product_name)
            .unwrap_or(DEFAULT_PRODUCT_NAME);
        let product_description = if branding.is_some_and(ProductBranding::is_renamed) {
            product_name
        } else {
            DEFAULT_PRODUCT_DESCRIPTION
        };
        let favicon_url = branding
            .and_then(|b| b.favicon_url.as_deref())
            .map(str::trim)
            .filter(|u| !u.is_empty());
        let html = page.render(|slot, html| match slot {
            Slot::Environment => html.push_str(&environment),
            Slot::ProductName => write_escaped(html, product_name),
            Slot::ProductDescription => write_escaped(html, product_description),
            Slot::ProductFaviconUrl => {
                if let Some(url) = favicon_url {
                    write_escaped(html, url);
                }
            }
            slot => write(slot, html),
        });
        let mut response = Response::new(Body::from(html));
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        if page.has(Slot::Environment) {
            set_environment_cache_headers(headers);
        }
        response
    }
}

/// Node's `setFrontendEnvironmentCacheHeaders`.
fn set_environment_cache_headers(headers: &mut HeaderMap) {
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(FRONTEND_ENVIRONMENT_CACHE_CONTROL),
    );
    headers.insert(PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(EXPIRES, HeaderValue::from_static("0"));
}

/// A build file that is not there: 404, never kept, never a page.
fn static_file_not_found() -> Response {
    let mut response = Response::new(Body::from("Not found"));
    *response.status_mut() = StatusCode::NOT_FOUND;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Whether `path` is a sign-in page (Node's `isSignInPagePath`).
pub fn is_sign_in_page_path(path: &str) -> bool {
    let trimmed = path.trim_end_matches('/');
    let trimmed = if trimmed.is_empty() { "/" } else { trimmed };
    trimmed == "/accounts" || trimmed == "/accounts/login"
}

/// Sends a server's first visitor from sign-in to sign-up, keeping the query
/// (Node's `sendToRegisterBeforeFirstAccount`).
fn register_first_account(uri: &Uri) -> Response {
    let location = match uri.query() {
        Some(query) => format!("{REGISTER_PAGE_PATH}?{query}"),
        None => REGISTER_PAGE_PATH.to_string(),
    };
    let mut response = Response::new(Body::from(format!("Found. Redirecting to {location}")));
    *response.status_mut() = StatusCode::FOUND;
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // A URI's query holds only what a header value may.
    let location = HeaderValue::from_str(&location).ok();
    headers.extend(location.map(|location| (LOCATION, location)));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use http_body_util::BodyExt as _;
    use ou_auth::crypto_tokens::TokenSigningKey;
    use ou_auth::store::InMemoryIdentityStore;
    use ou_config::EnvSource;
    use ou_frontend_host::spa::{CustomDomainKind, InMemoryFrontendResolver};
    use sqlx::postgres::PgPoolOptions;
    use std::fs;
    use uuid::Uuid;

    #[derive(Debug)]
    struct StaticBranding(Option<ProductBranding>);

    #[async_trait]
    impl ProductBrandingProvider for StaticBranding {
        async fn current_branding(&self) -> Option<ProductBranding> {
            self.0.clone()
        }
    }

    async fn read_body(response: Response) -> Result<String, Box<dyn std::error::Error>> {
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok(String::from_utf8(bytes.to_vec())?)
    }

    fn write_fixture_tree(app_root: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let fs_root = app_root.join("FeatureSet");
        // Dashboard
        let dash_views = fs_root.join("Dashboard").join("views");
        let dash_public = fs_root.join("Dashboard").join("public");
        fs::create_dir_all(&dash_views)?;
        fs::create_dir_all(&dash_public)?;
        fs::write(
            dash_views.join("index.html"),
            "<html><head><title>OneUptime Dashboard</title><link rel=\"icon\" href=\"/dashboard/assets/img/favicons/favicon.ico\"></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            dash_views.join("index.branded.html"),
            "<html><head><title>__OU_PRODUCT_NAME__ Dashboard</title><meta name=\"description\" content=\"__OU_PRODUCT_DESCRIPTION__\"></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            dash_views.join("index.favicon.html"),
            "<html><head><title>__OU_PRODUCT_NAME__ Dashboard</title><meta name=\"description\" content=\"__OU_PRODUCT_DESCRIPTION__\"><link rel=\"icon\" href=\"__OU_PRODUCT_FAVICON_URL__\"></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            dash_public.join("manifest.json"),
            r#"{"name":"OneUptime","short_name":"OneUptime","icons":[{"src":"/dashboard/assets/img/favicons/android-chrome-192x192.png","sizes":"192x192","type":"image/png"}]}"#,
        )?;

        // Accounts (with form-domain pages)
        let accounts_views = fs_root.join("Accounts").join("views");
        fs::create_dir_all(&accounts_views)?;
        fs::write(
            accounts_views.join("index.html"),
            "<html><head><title>OneUptime Accounts</title></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            accounts_views.join("index.branded.html"),
            "<html><head><title>__OU_PRODUCT_NAME__ Accounts</title></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            accounts_views.join("index.favicon.html"),
            "<html><head><title>__OU_PRODUCT_NAME__ Accounts</title><link rel=\"icon\" href=\"__OU_PRODUCT_FAVICON_URL__\"></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            accounts_views.join("index.form.html"),
            "<html><head><title>__OU_FORM_DOMAIN_PAGE_TITLE__</title><link rel=\"icon\" href=\"/default.ico\"></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            accounts_views.join("index.form.favicon.html"),
            "<html><head><title>__OU_FORM_DOMAIN_PAGE_TITLE__</title><link rel=\"icon\" href=\"__OU_PRODUCT_FAVICON_URL__\"></head><body>__OU_ENV__</body></html>",
        )?;

        // AdminDashboard
        let admin_views = fs_root.join("AdminDashboard").join("views");
        fs::create_dir_all(&admin_views)?;
        fs::write(
            admin_views.join("index.html"),
            "<html><head><title>OneUptime Admin</title></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            admin_views.join("index.branded.html"),
            "<html><head><title>__OU_PRODUCT_NAME__ Admin</title></head><body>__OU_ENV__</body></html>",
        )?;
        fs::write(
            admin_views.join("index.favicon.html"),
            "<html><head><title>__OU_PRODUCT_NAME__ Admin</title><link rel=\"icon\" href=\"__OU_PRODUCT_FAVICON_URL__\"></head><body>__OU_ENV__</body></html>",
        )?;
        Ok(())
    }

    fn build_host(
        app_root: &Path,
        billing_enabled: bool,
        branding: Option<ProductBranding>,
    ) -> Result<FrontendHost, Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("HOST", "status.example.com"),
            ("HTTP_PROTOCOL", "https"),
            (
                "BILLING_ENABLED",
                if billing_enabled { "true" } else { "false" },
            ),
        ]);
        let pool = PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(50))
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/unused")?;
        let mut resolver = InMemoryFrontendResolver::default();
        resolver.custom_domains.insert(
            "forms.custom.test".to_string(),
            CustomDomainKind::FormDomain,
        );
        resolver.form_names.insert(
            "forms.custom.test".to_string(),
            "Security Intake".to_string(),
        );
        let host = FrontendHost::new(
            FrontendSettings {
                app_root: app_root.to_path_buf(),
                host: "status.example.com".to_string(),
                billing_enabled,
                tag_manager: false,
            },
            FrontendEnvironment::new(&env, &["HOST".to_string()], pool.clone()),
            FirstAccount::new(pool, billing_enabled),
            AdminPageAccess::new(
                Arc::new(InMemoryIdentityStore::new()),
                TokenSigningKey::from_encryption_secret(Some("test-signing-key")),
            ),
            PublicPages {
                resolver: Arc::new(resolver),
                client_ip: ClientIpResolver::from_env(&env),
            },
        )
        .with_branding(Arc::new(StaticBranding(branding)));
        Ok(host)
    }

    /// `A4-T1-08`: Enterprise `ProductBranding` applies to `/manifest.json` (when `!billing_enabled`),
    /// `/dashboard/manifest.json`, and initial SPA HTML shells (Dashboard, Accounts, AdminDashboard,
    /// and form-domain pages), with `Cache-Control: no-cache` on branded manifests and HTML escaping.
    #[tokio::test]
    async fn product_branding_applies_to_manifests_and_initial_spa_html_shells(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("ou-a4-branding-{}", Uuid::new_v4()));
        write_fixture_tree(&dir)?;

        let primary_headers = || {
            let mut h = HeaderMap::new();
            h.insert("host", HeaderValue::from_static("status.example.com"));
            h
        };

        let custom_branding = ProductBranding {
            product_name: Some("Acme <Ops> & Co".to_string()),
            favicon_url: Some("https://cdn.acme.test/icon.png?v=1&a=2".to_string()),
            ..ProductBranding::default()
        };

        // 1. Self-hosted (!billing_enabled): BOTH /manifest.json and /dashboard/manifest.json are branded.
        let host = build_host(&dir, false, Some(custom_branding.clone()))?;
        for path in ["/manifest.json", "/dashboard/manifest.json"] {
            let uri: Uri = path.parse()?;
            let resp = host
                .answer(&Method::GET, &uri, &primary_headers(), None)
                .await
                .ok_or_else(|| format!("expected response for {path}"))?;
            assert_eq!(resp.status(), StatusCode::OK, "{path}");
            assert_eq!(
                resp.headers()
                    .get(CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("no-cache"),
                "{path} must set Cache-Control: no-cache when branded"
            );
            assert_eq!(
                resp.headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("application/manifest+json; charset=utf-8"),
                "{path}"
            );
            let json: serde_json::Value = serde_json::from_str(&read_body(resp).await?)?;
            assert_eq!(json["name"], serde_json::json!("Acme <Ops> & Co"), "{path}");
            assert_eq!(
                json["short_name"],
                serde_json::json!("Acme <Ops> & Co"),
                "{path}"
            );
            assert_eq!(
                json["icons"][0]["src"],
                serde_json::json!("https://cdn.acme.test/icon.png?v=1&a=2"),
                "{path}"
            );
        }

        // 2. Cloud (billing_enabled): /dashboard/manifest.json is branded, /manifest.json is NOT intercepted.
        let cloud_host = build_host(&dir, true, Some(custom_branding.clone()))?;
        let dash_uri: Uri = "/dashboard/manifest.json".parse()?;
        let dash_resp = cloud_host
            .answer(&Method::GET, &dash_uri, &primary_headers(), None)
            .await
            .ok_or("expected /dashboard/manifest.json")?;
        let dash_json: serde_json::Value = serde_json::from_str(&read_body(dash_resp).await?)?;
        assert_eq!(dash_json["name"], serde_json::json!("Acme <Ops> & Co"));

        let root_uri: Uri = "/manifest.json".parse()?;
        let root_resp = cloud_host
            .answer(&Method::GET, &root_uri, &primary_headers(), None)
            .await;
        if let Some(resp) = root_resp {
            let body = read_body(resp).await?;
            assert!(
                !body.contains("Acme <Ops> & Co"),
                "/manifest.json must not be branded when billing_enabled=true"
            );
        }

        // 3. Initial SPA HTML shells substitute ProductName, ProductDescription, and ProductFaviconUrl
        //    with HTML escaping and select the favicon variant when favicon_url is set.
        for (path, expected_title_suffix) in [
            ("/dashboard/", "Dashboard"),
            ("/accounts/register", "Accounts"),
            ("/admin/", "Admin"),
        ] {
            let uri: Uri = path.parse()?;
            let resp = host
                .answer(&Method::GET, &uri, &primary_headers(), None)
                .await
                .ok_or_else(|| format!("expected SPA HTML for {path}"))?;
            assert_eq!(resp.status(), StatusCode::OK, "{path}");
            let html = read_body(resp).await?;
            assert!(
                html.contains(&format!(
                    "<title>Acme &lt;Ops&gt; &amp; Co {expected_title_suffix}</title>"
                )),
                "{path}: {html}"
            );
            assert!(
                html.contains("href=\"https://cdn.acme.test/icon.png?v=1&amp;a=2\""),
                "{path}: {html}"
            );
        }

        // 4. Renamed without custom favicon selects `.branded.html` (no custom favicon link).
        let name_only = ProductBranding {
            product_name: Some("Nimbus".to_string()),
            ..ProductBranding::default()
        };
        let name_host = build_host(&dir, false, Some(name_only))?;
        let resp = name_host
            .answer(
                &Method::GET,
                &"/dashboard/".parse()?,
                &primary_headers(),
                None,
            )
            .await
            .ok_or("expected /dashboard/")?;
        let html = read_body(resp).await?;
        assert!(html.contains("<title>Nimbus Dashboard</title>"), "{html}");
        assert!(html.contains("content=\"Nimbus\""), "{html}");
        assert!(!html.contains("__OU_PRODUCT_"), "{html}");

        // 5. Form custom domain uses `index.form.favicon.html` when custom favicon is active.
        let mut form_headers = HeaderMap::new();
        form_headers.insert("host", HeaderValue::from_static("forms.custom.test"));
        let form_resp = host
            .answer(&Method::GET, &"/".parse()?, &form_headers, None)
            .await
            .ok_or("expected form domain page")?;
        let form_html = read_body(form_resp).await?;
        assert!(form_html.contains("Security Intake"), "{form_html}");
        assert!(
            form_html.contains("href=\"https://cdn.acme.test/icon.png?v=1&amp;a=2\""),
            "{form_html}"
        );

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
