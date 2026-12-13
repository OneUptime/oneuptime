//! The React frontends, served as Node's Frontend feature set serves them
//! (`packages/App/FeatureSet/Frontend/Index.ts`): under each frontend's
//! prefix its built files, its `env.js`, a 404 for a build file that is not
//! there, and its page for every other address; at the root the
//! Dashboard's PWA files and, for the primary host of a server without
//! billing, the Dashboard's page.
//!
//! Each page is the frontend's `views/index.ejs`, rendered when the image
//! is built (`rust/crates/ou-app/frontend/render-pages.js`) with the
//! branding, stylesheet and entry script Node fills in, and a placeholder
//! where Node writes the environment: each request fills it in, as Node's
//! `renderFrontendIndexPage` does.

pub mod admin;
pub mod env;
pub mod files;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, EXPIRES, HOST, LOCATION, PRAGMA};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use ou_frontend_host::ingress::is_primary_host;
use ou_frontend_host::spa::{is_frontend_static_file_path, should_skip_dashboard_fallback_route};
use ou_security::http_guards::StatusPageContentSecurityPolicy;
use sqlx::PgPool;

use self::admin::AdminPageAccess;
use self::env::FrontendEnvironment;
use ou_frontend_host::spa::FRONTEND_ENVIRONMENT_CACHE_CONTROL;

/// Where a rendered page has Node's environment script written into it.
pub const ENVIRONMENT_PLACEHOLDER: &str = "/*__ONEUPTIME_FRONTEND_ENVIRONMENT__*/";

/// The file a frontend's view renders to: `index.html`, with `.gtm` for
/// the page that loads Google Tag Manager and `.noindex` for a status page
/// search engines must not keep.
pub fn page_file(tag_manager: bool, noindex: bool) -> String {
    format!(
        "index{}{}.html",
        if tag_manager { ".gtm" } else { "" },
        if noindex { ".noindex" } else { "" }
    )
}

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
}

/// A rendered page, and where the environment goes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    html: String,
}

impl Page {
    /// The page `html`, with [`ENVIRONMENT_PLACEHOLDER`] where the environment goes.
    pub fn new(html: String) -> Self {
        Self { html }
    }

    /// Reads the page at `path`, if there is one.
    pub fn read(path: &Path) -> Option<Self> {
        std::fs::read_to_string(path).ok().map(Self::new)
    }

    /// The page with `environment` in place of the placeholder; `None` when
    /// the page has no place for it.
    fn with_environment(&self, environment: &str) -> Option<String> {
        self.html
            .contains(ENVIRONMENT_PLACEHOLDER)
            .then(|| self.html.replacen(ENVIRONMENT_PLACEHOLDER, environment, 1))
    }
}

/// A frontend's files and pages.
#[derive(Debug, Clone)]
struct Site {
    frontend: Frontend,
    public: PathBuf,
    /// Its pages, by [`Site::variant`].
    pages: [Option<Page>; 4],
}

impl Site {
    fn read(frontend: Frontend, folder: &Path) -> Self {
        let views = folder.join("views");
        let read = |tag_manager, noindex| Page::read(&views.join(page_file(tag_manager, noindex)));
        Self {
            frontend,
            public: folder.join("public"),
            pages: [
                read(false, false),
                read(true, false),
                read(false, true),
                read(true, true),
            ],
        }
    }

    fn variant(tag_manager: bool, noindex: bool) -> usize {
        usize::from(tag_manager) + 2 * usize::from(noindex)
    }

    /// The page to send: with Tag Manager when it is on, noindex when asked,
    /// falling back to the page without either.
    fn page(&self, tag_manager: bool, noindex: bool) -> Option<&Page> {
        [
            (tag_manager, noindex),
            (false, noindex),
            (tag_manager, false),
            (false, false),
        ]
        .into_iter()
        .find_map(|(tag_manager, noindex)| self.pages[Self::variant(tag_manager, noindex)].as_ref())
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
}

impl FrontendHost {
    /// The frontends under `settings.app_root`, their pages read once; the
    /// Admin Dashboard's refused to whom `admin` refuses it.
    pub fn new(
        settings: FrontendSettings,
        environment: FrontendEnvironment,
        first_account: FirstAccount,
        admin: AdminPageAccess,
    ) -> Self {
        let feature_sets = settings.app_root.join("FeatureSet");
        let read = |frontend: Frontend| Site::read(frontend, &feature_sets.join(frontend.folder()));
        let sites = Frontend::ALL
            .iter()
            .filter(|&&frontend| frontend != Frontend::Dashboard)
            .map(|&frontend| read(frontend))
            .collect();
        Self {
            sites,
            dashboard: read(Frontend::Dashboard),
            dashboard_public: feature_sets.join("Dashboard").join("public"),
            settings,
            environment,
            first_account,
            admin,
        }
    }

    /// The frontends whose pages were not found (an image built without them).
    pub fn missing_pages(&self) -> Vec<Frontend> {
        self.every_site()
            .filter(|site| site.page(false, false).is_none())
            .map(|site| site.frontend)
            .collect()
    }

    /// The answer to a request, or `None` when no frontend takes it (Node's
    /// `next()`).
    pub async fn answer(
        &self,
        method: &Method,
        uri: &Uri,
        request: &HeaderMap,
    ) -> Option<Response> {
        if method != Method::GET && method != Method::HEAD {
            return None;
        }
        let path = uri.path();
        let host = request.get(HOST).and_then(|value| value.to_str().ok());
        let primary = is_primary_host(host, &self.settings.host);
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
        if self.settings.billing_enabled || !primary {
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
                return Some(self.env_js().await);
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
    async fn env_js(&self) -> Response {
        let mut response = Response::new(Body::from(self.environment.script().await));
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("text/javascript"));
        set_environment_cache_headers(response.headers_mut());
        response
    }

    /// A frontend's page (Node's `renderFrontendIndexPage`).
    async fn page(&self, site: &Site, uri: &Uri, request: &HeaderMap) -> Option<Response> {
        let path = uri.path();
        if site.frontend == Frontend::Accounts
            && is_sign_in_page_path(path)
            && self.first_account.is_waiting().await
        {
            return Some(register_first_account(uri));
        }
        if site.frontend == Frontend::AdminDashboard {
            if let Some(refusal) = self.admin.refusal(request).await {
                return Some(refusal);
            }
        }
        // Node's fallback status page: no page's own setting is known, and a
        // preview address is never indexed (isSearchEngineIndexingAllowed).
        let noindex = site.frontend == Frontend::StatusPage && path.contains("/status-page/");
        let page = site.page(self.settings.tag_manager, noindex)?;
        let environment = self.environment.inline_script().await;
        let (html, carries_environment) = match page.with_environment(&environment) {
            Some(html) => (html, true),
            None => (page.html.clone(), false),
        };
        let mut response = Response::new(Body::from(html));
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        if carries_environment {
            set_environment_cache_headers(headers);
        }
        if site.frontend == Frontend::StatusPage {
            StatusPageContentSecurityPolicy::apply(path, headers);
        }
        if noindex {
            headers.insert(
                "x-robots-tag",
                HeaderValue::from_static(NOINDEX_ROBOTS_DIRECTIVE),
            );
        }
        Some(response)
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
